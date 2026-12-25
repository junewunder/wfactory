#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jobs::{JobId, memory_minute};
use lane::{
    CHECK_STEP, CheckRunTag, REVIEW_STEP, SESSION_STEP, SessionJobTag, stack_named_tests_job_tag,
};
use mining::{
    JobsSpent, RankedBy, UnitsSpent, Used, Work, WorkSpent, job_runs, jobs_spent, units_spent,
};
use rusqlite::params;
use serde_json::{Value, json};
use store::Store;
use tracker::{RunId, Tracker};
use wf::{SignedDuration, Timestamp, UnitId};

const MINUTE_MS: i64 = 60_000;
const MIB: i64 = 1 << 20;
const GIB: i64 = 1 << 30;
const NOW: i64 = 10_000;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

struct Machine {
    _state: tempfile::TempDir,
    store: Store,
    jobs: i64,
    seq: u32,
}

impl Machine {
    fn new() -> Machine {
        let state = tempfile::tempdir().unwrap();
        let store = Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        Machine {
            _state: state,
            store,
            jobs: 0,
            seq: 0,
        }
    }

    fn unit(&mut self, title: &str) -> UnitId {
        Tracker::new(&mut self.store)
            .add(title, "", "issue", at(-1))
            .unwrap()
    }

    fn step(&mut self, unit: UnitId, attempt: u32, kind: &str, input: &Value) -> (i64, String) {
        self.seq += 1;
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![unit.0, attempt, self.seq, kind, input.to_string()],
        )
        .unwrap();
        (
            sql.last_insert_rowid(),
            format!("t{unit}.a{attempt}.s{}", self.seq),
        )
    }

    fn session(&mut self, unit: UnitId, attempt: u32) -> (i64, String) {
        let named = |name: &str| json!({"name": name, "command": ["cargo", name]});
        self.step(
            unit,
            attempt,
            SESSION_STEP,
            &json!({
                "may_run": [named("docs"), named("xtask_check")],
                "may_start": [named("build"), named("lane_lib")],
            }),
        )
    }

    fn job(
        &mut self,
        tag: Option<&str>,
        command: &[&str],
        from: i64,
        until: Option<i64>,
        most: &[i64],
    ) -> JobId {
        self.jobs += 1;
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO job (id, name, tag, state, spec, launched_at, ended_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.jobs,
                format!("job-{}", self.jobs),
                tag,
                if until.is_some() { "exited" } else { "running" },
                json!({"command": command}).to_string(),
                at(from).as_millisecond(),
                until.map(|until| at(until).as_millisecond()),
            ],
        )
        .unwrap();
        for (minute, most) in (memory_minute(at(from))..).zip(most) {
            sql.execute(
                "INSERT INTO job_memory (job, minute, most) VALUES (?1, ?2, ?3)",
                params![self.jobs, minute, most],
            )
            .unwrap();
        }
        JobId(self.jobs)
    }

    fn by(&self, since: Option<i64>, ranked_by: RankedBy) -> JobsSpent {
        jobs_spent(self.store.sql().unwrap(), since.map(at), at(NOW), ranked_by).unwrap()
    }

    fn by_unit(&self, ranked_by: RankedBy) -> UnitsSpent {
        units_spent(self.store.sql().unwrap(), None, at(NOW), ranked_by).unwrap()
    }
}

fn session_check(unit: UnitId, attempt: u32, effect: i64, run: u32) -> String {
    CheckRunTag {
        unit,
        attempt,
        effect,
        check: 1,
        run,
    }
    .to_string()
}

fn session_job(unit: UnitId, attempt: u32, effect: i64, run: u32) -> String {
    SessionJobTag {
        unit,
        attempt,
        effect,
        offered: 1,
        run,
    }
    .to_string()
}

fn used(runs: usize, minutes: i64, memory_byte_minutes: i64) -> Used {
    Used {
        runs,
        still_running: 0,
        time_ms: minutes * MINUTE_MS,
        memory_byte_minutes: Some(memory_byte_minutes),
        runs_memory_not_kept: 0,
    }
}

fn gate_check() -> Work {
    Work::GateCheck(String::from("xtask_check"))
}

fn minutes_of_a_job_that_slept_eight_hours(until: i64, since: Option<i64>) -> i64 {
    let mut machine = Machine::new();
    let job = machine.job(None, &["cargo"], 0, Some(until), &[]);
    let ending = json!({"how": "exited", "code": 0, "asleep_ms": 8 * 60 * MINUTE_MS});
    machine
        .store
        .sql()
        .unwrap()
        .execute(
            "UPDATE job SET ending = ?1 WHERE id = ?2",
            params![ending.to_string(), job.0],
        )
        .unwrap();
    let runs = job_runs(machine.store.sql().unwrap(), since.map(at), at(NOW)).unwrap();
    runs[0].time_ms / MINUTE_MS
}

#[test]
fn time_the_machine_slept_is_not_time_a_job_took() {
    let ended = 8 * 60 + 8;
    assert_eq!(minutes_of_a_job_that_slept_eight_hours(ended, None), 8);
    assert_eq!(minutes_of_a_job_that_slept_eight_hours(ended, Some(4)), 8);
}

#[test]
fn sleep_before_the_period_takes_nothing_off_the_time_a_job_worked_in_it() {
    let (woke, ended) = (9 * 60, 10 * 60);
    assert_eq!(
        minutes_of_a_job_that_slept_eight_hours(ended, Some(woke)),
        60
    );
}

#[test]
fn six_long_runs_of_a_check_rank_above_thirty_short_runs_of_a_job() {
    let mut machine = Machine::new();
    let unit = machine.unit("Greet the world");
    let (effect, _) = machine.session(unit, 1);
    for run in 0..30 {
        let tag = session_job(unit, 1, effect, run + 1);
        let from = i64::from(run) * 2;
        machine.job(Some(&tag), &["cargo"], from, Some(from + 1), &[GIB]);
    }
    for run in 0..6 {
        let (_, tag) = machine.step(unit, 1, CHECK_STEP, &json!({"name": "xtask_check"}));
        let from = 100 + run * 30;
        machine.job(
            Some(&tag),
            &["cargo"],
            from,
            Some(from + 20),
            &[4 * GIB; 20],
        );
    }
    let ranked = vec![
        WorkSpent {
            work: gate_check(),
            used: used(6, 120, 8 * 60 * GIB),
        },
        WorkSpent {
            work: Work::SessionJob(String::from("lane_lib")),
            used: used(30, 30, 30 * GIB),
        },
    ];
    for by in [RankedBy::Time, RankedBy::Memory] {
        assert_eq!(machine.by(None, by).jobs, ranked);
    }
    assert_eq!(
        machine.by(None, RankedBy::Time).human(),
        "TIME  MEMORY          RUNS  JOB\n\
         2h    8.00 GiB-hours  6     xtask_check (gate check)\n\
         30m   0.50 GiB-hours  30    lane_lib (a session's job)"
    );
}

#[test]
fn a_short_peak_counts_by_its_kept_minutes_and_not_by_the_run_time() {
    let mut machine = Machine::new();
    let peak = 28 * GIB / 10;
    let mut most = vec![peak];
    most.extend([100 * MIB; 40]);
    machine.job(None, &["spiky"], 0, Some(41), &most);
    machine.job(None, &["steady"], 0, Some(41), &[300 * MIB; 41]);
    let spent = machine.by(None, RankedBy::Memory);
    let kept: Vec<_> = spent
        .jobs
        .iter()
        .map(|spent| (spent.work.clone(), spent.used))
        .collect();
    assert_eq!(
        kept,
        vec![
            (
                Work::Command(String::from("steady")),
                used(1, 41, 41 * 300 * MIB)
            ),
            (
                Work::Command(String::from("spiky")),
                used(1, 41, peak + 40 * 100 * MIB)
            ),
        ]
    );
    assert!(
        spent.human().contains("0.11 GiB-hours"),
        "{}",
        spent.human()
    );
}

#[test]
fn a_job_with_no_kept_minute_reads_memory_not_kept_and_stays_out_of_the_figure() {
    let mut machine = Machine::new();
    machine.job(None, &["unfollowed"], 0, Some(500), &[]);
    machine.job(None, &["idle"], 0, Some(1), &[0]);
    machine.job(None, &["mixed"], 0, Some(60), &[GIB; 60]);
    machine.job(None, &["mixed"], 100, Some(160), &[]);
    let spent = machine.by(None, RankedBy::Memory);
    assert_eq!(
        spent.human(),
        "TIME    MEMORY                                     RUNS  JOB\n\
         2h      1.00 GiB-hours, memory not kept for 1 run  2     mixed\n\
         1m      0.00 GiB-hours                             1     idle\n\
         8h 20m  memory not kept                            1     unfollowed"
    );
    let last = serde_json::to_value(&spent).unwrap()["jobs"][2].clone();
    assert_eq!(
        last,
        json!({
            "kind": "command",
            "name": "unfollowed",
            "runs": 1,
            "still_running": 0,
            "time_ms": 500 * MINUTE_MS,
            "memory_byte_minutes": null,
            "runs_memory_not_kept": 1,
        })
    );
}

#[test]
fn units_have_their_jobs_of_every_attempt_and_the_rest_are_apart() {
    let mut machine = Machine::new();
    let greet = machine.unit("Greet the world");
    let part = machine.unit("Say goodbye");
    for attempt in [1, 2] {
        let (effect, tag) = machine.session(greet, attempt);
        machine.job(Some(&tag), &["claude"], 0, Some(30), &[MIB; 30]);
        let own = session_check(greet, attempt, effect, 1);
        machine.job(Some(&own), &["cargo"], 40, Some(50), &[GIB; 10]);
        let (_, gate) = machine.step(
            greet,
            attempt,
            CHECK_STEP,
            &json!({"name": "xtask_check", "command": ["cargo"]}),
        );
        machine.job(Some(&gate), &["cargo"], 60, Some(65), &[2 * GIB; 5]);
    }
    let (_, review) = machine.step(part, 1, REVIEW_STEP, &json!({}));
    machine.job(Some(&review), &["claude"], 0, Some(7), &[MIB; 7]);
    let (effect, _) = machine.session(part, 3);
    let build = format!("t{part}.a3.e{effect}.kabc.r1");
    machine.job(Some(&build), &["make", "all"], 0, Some(2), &[50 * GIB; 2]);
    let owners = "o0193abcdef.j0.r1.l60000";
    machine.job(Some(owners), &["make", "all"], 0, Some(3), &[]);
    machine.job(Some("run1.m1.n1"), &["wf", "lane"], 0, None, &[MIB]);

    let spent = machine.by_unit(RankedBy::Time);
    let units: Vec<_> = spent
        .units
        .iter()
        .map(|spent| (spent.title.as_deref().unwrap(), spent.unit, spent.used))
        .collect();
    let of_greet = used(6, 90, 60 * MIB + 40 * GIB);
    let of_part = used(2, 9, 7 * MIB + 100 * GIB);
    assert_eq!(
        units,
        vec![
            ("Greet the world", greet, of_greet),
            ("Say goodbye", part, of_part)
        ]
    );
    assert_eq!(
        spent.no_unit,
        Used {
            runs: 2,
            still_running: 1,
            time_ms: (3 + NOW) * MINUTE_MS,
            memory_byte_minutes: Some(MIB),
            runs_memory_not_kept: 1,
        }
    );
    let by_memory = machine.by_unit(RankedBy::Memory);
    assert_eq!(by_memory.units.first().unwrap().unit, part);
    let said = spent.human();
    assert!(said.contains("6     Greet the world (unit 1)"), "{said}");
    assert!(
        said.ends_with("Jobs whose tag names no unit: 166h 43m, under 0.01 GiB-hours, memory not kept for 1 run, runs: 2, 1 still running"),
        "{said}"
    );

    let jobs = machine.by(None, RankedBy::Time).jobs;
    let of = |work: Work| jobs.iter().find(|spent| spent.work == work).unwrap().used;
    assert_eq!(of(gate_check()), used(2, 10, 20 * GIB));
    assert_eq!(
        of(Work::SessionCheck(String::from("xtask_check"))),
        used(2, 20, 20 * GIB)
    );
    assert_eq!(of(Work::Session), used(2, 60, 60 * MIB));
    assert_eq!(of(Work::Review), used(1, 7, 7 * MIB));
    assert_eq!(of(Work::Command(String::from("make all"))).runs, 2);
}

#[test]
fn a_period_counts_only_the_time_and_the_minutes_that_lie_in_it() {
    let mut machine = Machine::new();
    machine.job(None, &["before"], 0, Some(99), &[GIB; 99]);
    let across = machine.job(None, &["across"], 90, Some(110), &[GIB; 20]);
    let unfollowed_since = machine.job(None, &["lapsed"], 90, Some(110), &[GIB; 5]);
    let open = machine.job(None, &["open"], NOW - 5, None, &[GIB; 5]);
    let runs = job_runs(machine.store.sql().unwrap(), Some(at(100)), at(NOW)).unwrap();
    let kept: Vec<_> = runs
        .iter()
        .map(|run| {
            (
                run.job,
                run.time_ms / MINUTE_MS,
                run.memory_byte_minutes,
                run.still_running,
            )
        })
        .collect();
    assert_eq!(
        kept,
        vec![
            (across, 10, Some(10 * GIB), false),
            (unfollowed_since, 10, None, false),
            (open, 5, Some(5 * GIB), true),
        ]
    );
    let later = at(NOW).checked_add(SignedDuration::from_mins(5)).unwrap();
    let ended = Machine::new();
    let none = jobs_spent(
        ended.store.sql().unwrap(),
        Some(later),
        later,
        RankedBy::Time,
    )
    .unwrap();
    assert_eq!(none.human(), format!("no job has run since {later}"));
}

#[test]
fn the_stack_landers_runs_of_different_named_tests_are_one_kind_of_work() {
    let mut machine = Machine::new();
    for (run, test) in [(None, "a.rs: greets"), (Some(RunId(7)), "b.rs: waves")] {
        let tag = stack_named_tests_job_tag(run, "abc", at(0));
        machine.job(Some(&tag), &["named-tests", test], 0, Some(1), &[GIB]);
    }
    let spent = machine.by(None, RankedBy::Time);
    assert_eq!(
        spent.jobs,
        vec![WorkSpent {
            work: Work::StackLanderNamedTests,
            used: used(2, 2, 2 * GIB),
        }]
    );
    assert!(
        spent.human().ends_with("2     named tests (stack lander)"),
        "{}",
        spent.human()
    );
}

#[test]
fn a_job_whose_step_the_store_does_not_name_counts_under_its_command() {
    let mut machine = Machine::new();
    let unit = machine.unit("Greet the world");
    let (effect, _) = machine.step(unit, 1, SESSION_STEP, &json!({"may_run": []}));
    let (_, started) = machine.step(unit, 1, "start", &json!({"name": "sweep"}));
    for tag in [
        session_check(unit, 1, effect, 1),
        session_job(unit, 1, effect + 40, 1),
        String::from("t9.a1.s77"),
        started,
        String::from("stack-lander:run1:abc:0"),
    ] {
        machine.job(Some(&tag), &["sh", "-c", "a\n b"], 0, Some(1), &[GIB]);
    }
    let spent = machine.by(None, RankedBy::Time);
    assert_eq!(
        spent.jobs,
        vec![WorkSpent {
            work: Work::Command(String::from("sh -c 'a\n b'")),
            used: used(5, 5, 5 * GIB),
        }]
    );
    assert!(
        spent.human().ends_with("5     sh -c 'a b'"),
        "{}",
        spent.human()
    );
}
