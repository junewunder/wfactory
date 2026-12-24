#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mining::{MachineMemory, MachineSpent, StateLog, Waits, machine_spent};
use os::Memory;
use rusqlite::{Connection, params};
use serde_json::json;
use store::Store;
use tracker::{LaneWaits, RoomWait, Runs, Tracker, UnitId, Up, WaitsOn};
use wf::Timestamp;

const MINUTE_MS: i64 = 60_000;
const GIB: u64 = 1 << 30;
const NOW: i64 = 120;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn waits(waits: usize, minutes: i64) -> Waits {
    Waits {
        waits,
        waited_ms: minutes * MINUTE_MS,
    }
}

struct Period {
    state: tempfile::TempDir,
    store: Store,
    log: Connection,
    unit: UnitId,
}

impl Period {
    fn new() -> Period {
        let state = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let unit = Tracker::new(&mut store)
            .add("Greet the world", "", "issue", at(-60))
            .unwrap();
        let path = wf::log_path(state.path());
        drop(logdb::open(&path, String::from("fixture"), |error| panic!("{error}")).unwrap());
        let log = Connection::open(path).unwrap();
        Period {
            state,
            store,
            log,
            unit,
        }
    }

    fn job(&self, from: i64, most: &[u64], held: Option<u64>) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO job (name, state, spec, launched_at, ended_at)
             SELECT 'job-' || count(*), 'exited', '{\"command\":[\"make\"]}', ?1, ?2 FROM job",
            params![
                at(from).as_millisecond(),
                at(from + i64::try_from(most.len()).unwrap()).as_millisecond()
            ],
        )
        .unwrap();
        let job = sql.last_insert_rowid();
        for (minute, most) in (jobs::memory_minute(at(from))..).zip(most) {
            sql.execute(
                "INSERT INTO job_memory (job, minute, most, held) VALUES (?1, ?2, ?3, ?4)",
                params![
                    job,
                    minute,
                    i64::try_from(*most).unwrap(),
                    held.map(|held| i64::try_from(held).unwrap())
                ],
            )
            .unwrap();
        }
    }

    fn lane(&self, lane: &str, from: i64, until: Option<i64>) {
        let until = until.map(|until| at(until).as_microsecond());
        self.log
            .execute(
                "INSERT INTO span (invocation, name, target, fields, opened_at, closed_at)
                 SELECT 'process-' || count(*), 'lane', 'fixture', ?1, ?2, ?3 FROM span",
                params![
                    json!({"holder": lane}).to_string(),
                    at(from).as_microsecond(),
                    until
                ],
            )
            .unwrap();
    }

    fn waits(
        &mut self,
        holder: &str,
        memory: Option<u64>,
        slots: &[&str],
        from: i64,
        until: Option<i64>,
    ) {
        let wait = RoomWait {
            unit: self.unit,
            attempt: 1,
            memory,
            slots: slots.iter().map(|slot| String::from(*slot)).collect(),
            why: String::from("no room"),
        };
        let mut waits = LaneWaits::new(&mut self.store);
        waits.waits_for_room(holder, &wait, || at(from)).unwrap();
        if let Some(until) = until {
            assert!(waits.end(holder, WaitsOn::Room, || at(until)).unwrap());
        }
    }

    fn asked(&self, since: Option<i64>, alive: &[&str]) -> anyhow::Result<MachineSpent> {
        machine_spent(
            &StateLog::open(self.state.path()).unwrap(),
            self.store.sql().unwrap(),
            since.map(at),
            at(NOW),
            MachineMemory::of(Memory::Known { bytes: 30 * GIB }, 3 * GIB),
            ["heavy"],
            &|lane: &str| Ok(alive.contains(&lane)),
        )
    }

    fn spent(&self) -> MachineSpent {
        self.asked(Some(0), &[]).unwrap()
    }
}

#[test]
fn two_jobs_that_overlap_for_one_minute_add_up_in_that_minute() {
    let period = Period::new();
    period.job(10, &[4 * GIB, 4 * GIB], None);
    period.job(11, &[4 * GIB, 4 * GIB], None);
    let spent = period.spent();
    assert_eq!(spent.memory.highest_bytes, Some(8 * GIB));
    assert_eq!(spent.memory.highest_at, Some(at(11)));
    assert_eq!(spent.memory.median_bytes, Some(4 * GIB));
    assert_eq!(spent.memory.minutes_read, 3);
    let told = spent.human();
    assert!(told.contains("8.0 GiB, at "), "{told}");
    assert!(
        told.contains("27.0 GiB: 30.0 GiB less the 3.0 GiB kept back"),
        "{told}"
    );
}

#[test]
fn jobs_that_never_overlap_are_never_added_up() {
    let period = Period::new();
    period.job(10, &[4 * GIB, 4 * GIB], None);
    period.job(12, &[4 * GIB, 4 * GIB], None);
    period.job(-5, &[20 * GIB], None);
    assert_eq!(period.spent().memory.highest_bytes, Some(4 * GIB));
}

#[test]
fn files_kept_in_memory_are_left_out_where_they_were_read_apart() {
    let period = Period::new();
    period.job(10, &[9 * GIB], Some(2 * GIB));
    period.job(20, &[5 * GIB], None);
    let memory = period.spent().memory;
    assert_eq!(memory.highest_bytes, Some(5 * GIB));
    assert_eq!(memory.minutes_counting_files, 1);
    assert_eq!(memory.median_bytes, Some(7 * GIB / 2));
}

#[test]
fn a_period_with_no_job_read_has_no_memory_and_never_zero() {
    let spent = Period::new().spent();
    assert_eq!(spent.memory.median_bytes, None);
    assert_eq!(spent.memory.highest_bytes, None);
    assert!(spent.human().contains("no job was read"));
}

#[test]
fn a_lane_that_waited_ten_minutes_for_a_slot_names_the_slot_and_the_ten_minutes() {
    let mut period = Period::new();
    period.waits("lane-1", None, &["full-check"], 20, Some(30));
    let spent = period.spent();
    assert_eq!(spent.waits.memory, waits(0, 0));
    let slots: Vec<(&str, Waits)> = spent
        .waits
        .slots
        .iter()
        .map(|slot| (slot.slot.as_str(), slot.waits))
        .collect();
    assert_eq!(
        slots,
        [("full-check", waits(1, 10)), ("heavy", waits(0, 0))]
    );
    let told = spent.human();
    let row = told
        .lines()
        .find(|line| line.starts_with("the slot full-check"))
        .unwrap();
    assert!(row.contains(" 1 ") && row.ends_with("10m"), "{told}");
    assert!(
        told.contains("Only this factory's jobs are counted"),
        "{told}"
    );
}

#[test]
fn waits_are_cut_to_the_period_and_only_those_of_lanes_count() {
    let mut period = Period::new();
    period.waits("lane-1", Some(GIB), &["heavy"], -10, Some(5));
    period.waits("lane-2", None, &[], 10, Some(12));
    period.waits(lane::LANDER_HOLDER, Some(GIB), &[], 0, Some(60));
    let waited = period.spent().waits;
    assert_eq!(waited.memory, waits(1, 5));
    assert_eq!(waited.slots[0].waits, waits(1, 5));
    assert_eq!(waited.something_else, waits(1, 2));
}

#[test]
fn an_open_wait_counts_to_now_only_while_its_lane_lives() {
    let mut period = Period::new();
    period.lane("lane-1", 0, None);
    period.lane("lane-2", 0, Some(50));
    period.waits("lane-1", Some(GIB), &[], 100, None);
    period.waits("lane-2", Some(GIB), &[], 40, None);
    let spent = period.asked(Some(0), &["lane-1"]).unwrap();
    assert_eq!(spent.waits.memory, waits(2, 30));
}

#[test]
fn a_lane_counts_once_however_often_it_started_and_the_most_at_once_is_apart() {
    let period = Period::new();
    period.lane("lane-1", 0, Some(30));
    period.lane("lane-1", 30, Some(60));
    period.lane("lane-2", 10, Some(20));
    period.lane("lane-3", 20, Some(100));
    period.lane("lane-4", -50, Some(-1));
    let lanes = period.spent().lanes;
    assert_eq!((lanes.ran, lanes.most_at_once), (3, 2));
}

#[test]
fn the_open_run_is_the_period_unless_another_is_named() {
    let mut period = Period::new();
    period.job(10, &[9 * GIB], None);
    period.job(50, &[2 * GIB], None);
    let refused = period.asked(None, &[]).unwrap_err().to_string();
    assert!(refused.contains("--since"), "{refused}");
    let up = Up {
        lanes: Some(2),
        ..Up::default()
    };
    Runs::new(&mut period.store).up(&up, at(40)).unwrap();
    let run = period.asked(None, &[]).unwrap();
    assert_eq!(run.from, at(40));
    assert!(run.run.is_some());
    assert_eq!(run.memory.highest_bytes, Some(2 * GIB));
    let named = period.asked(Some(0), &[]).unwrap();
    assert_eq!(named.run, None);
    assert_eq!(named.memory.highest_bytes, Some(9 * GIB));
}
