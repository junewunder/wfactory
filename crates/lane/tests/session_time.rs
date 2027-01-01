#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{
    Ask, CheckRun, CheckRunner, Clock, Cx, Mode, Outcome, Programs, Run, RunAsk, RunCheck, Said,
    Stop, Submitted, Unanswered, session_scope,
};
use os::{Memory, Observed};
use support::{
    CRASH, Harness, SessionPlan, ask, exited, quiet_crashes, run_check, started_jobs, starts_of,
};
use tracker::{Tracker, UnitId};

const GIB: u64 = 1 << 30;
const UNIT: UnitId = UnitId(1);
const RUNNING: Observed = Observed::Running {
    pid: 4,
    memory_in_use: None,
};
const OWN_LIMIT: SignedDuration = SignedDuration::from_mins(90);
const CHECK_LIMIT: SignedDuration = SignedDuration::from_hours(2);
const PAST_ITS_OWN_LIMIT: &str = "lost: ran past its limit of 1h 30m";

fn ninety_minutes() -> Ask {
    Ask {
        time_limit: OWN_LIMIT,
        silent_after: Some(SignedDuration::from_hours(24)),
        asks_once_for: Vec::new(),
        may_run: vec![RunCheck {
            time_limit: CHECK_LIMIT,
            memory_needed: Some(GIB),
            ..run_check("tests", "long-tests")
        }],
        may_start: vec![Run {
            name: String::from("sweep"),
            command: vec![String::from("sweep")],
            time_limit: CHECK_LIMIT,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }],
        ..ask("fix it")
    }
}

fn one_session(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    Ok(Outcome::finished(
        match cx.session(&workspace, &ninety_minutes())? {
            Said::Cant { why, .. } => format!("submitted: {why}"),
            Said::Lost { how } => format!("lost: {how}"),
            other => format!("{other:?}"),
        },
    ))
}

#[derive(Debug, Clone, Copy)]
enum Act {
    StartsTheCheck,
    RestartsTheCheck,
    TheCheckEnds,
    AsksWithNoRoomFor(SignedDuration),
    StartsAJob,
    Submits,
    TheLaneIsKilledFor(SignedDuration),
}

struct Ended {
    note: String,
    at_minute: i64,
}

fn effect(harness: &Harness) -> i64 {
    harness
        .sql()
        .query_row("SELECT id FROM effect WHERE kind = 'session'", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn asks_for_the_check(harness: &Harness, wait: SignedDuration, restart: bool) -> CheckRun {
    let mut store = harness.store();
    let scope = session_scope(&store, &harness.state_dir, UNIT, 1, effect(harness)).unwrap();
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        passed_env: &BTreeMap::new(),
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: Duration::from_secs(10),
        poll: SignedDuration::from_secs(10),
        room_poll: SignedDuration::from_secs(15),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    let ask = RunAsk {
        check: String::from("tests"),
        wait,
        restart: if restart {
            lane::Restart::Always
        } else {
            lane::Restart::WhenFilesChanged
        },
    };
    scope
        .run_check(&mut runner, &ask, &mut Unanswered::new())
        .unwrap()
}

fn act(harness: &Harness, act: Act) {
    match act {
        Act::StartsTheCheck | Act::RestartsTheCheck => {
            harness.os.set_available(Memory::Known { bytes: 100 * GIB });
            let restart = matches!(act, Act::RestartsTheCheck);
            let answer = asks_for_the_check(harness, SignedDuration::ZERO, restart);
            assert!(matches!(answer, CheckRun::Running { .. }), "{answer:?}");
        }
        Act::TheCheckEnds => {
            let run = starts_of(harness, "long-tests").pop().unwrap();
            harness.os.set(&run.name, exited(0));
        }
        Act::AsksWithNoRoomFor(wait) => {
            harness.os.set_available(Memory::Known { bytes: 0 });
            let answer = asks_for_the_check(harness, wait, false);
            assert!(
                matches!(answer, CheckRun::WaitingForRoom { .. }),
                "{answer:?}"
            );
        }
        Act::StartsAJob => {
            started_jobs(
                &mut harness.store(),
                &harness.os,
                &harness.clock,
                &harness.state_dir,
                (UNIT, 1, effect(harness)),
                &[String::from("sweep")],
            );
        }
        Act::Submits => {
            lane::submit(
                &mut harness.store(),
                UNIT,
                1,
                effect(harness),
                Submitted::Cant,
                "worked to the end",
                harness.clock.now(),
            )
            .unwrap();
            let session = starts_of(harness, "claude").pop().unwrap();
            harness.os.set(&session.name, exited(0));
        }
        Act::TheLaneIsKilledFor(_) => std::panic::panic_any(CRASH),
    }
}

fn works(harness: &Harness) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(
        &mut setup,
        &Programs::new().with("one-session", one_session),
        Mode::UntilEmpty,
    )
    .unwrap();
}

fn minutes(start: Timestamp, now: Timestamp) -> i64 {
    now.duration_since(start).as_mins()
}

fn a_session_that(timeline: &[(i64, Act)]) -> Ended {
    quiet_crashes();
    let harness = Arc::new(Harness::new());
    harness.plan(SessionPlan::ends(vec![RUNNING]));
    harness.check_ends("long-tests", vec![RUNNING]);
    harness.check_ends("sweep", vec![RUNNING]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    Tracker::new(&mut harness.store())
        .add("fix the greeting", "", "one-session", harness.clock.now())
        .unwrap();
    let start = harness.clock.now();
    let lane_down_for: Vec<SignedDuration> = timeline
        .iter()
        .filter_map(|(_, act)| match act {
            Act::TheLaneIsKilledFor(down) => Some(*down),
            _ => None,
        })
        .collect();
    let to_come = Mutex::new(timeline.iter().copied().collect::<VecDeque<_>>());
    let hooked = Arc::downgrade(&harness);
    harness.clock.on_sleep(move |now| {
        let Some(harness) = hooked.upgrade() else {
            return;
        };
        let due = {
            let mut to_come = to_come.lock().unwrap();
            match to_come.front() {
                Some((at, _)) if *at <= minutes(start, now) => to_come.pop_front(),
                _ => None,
            }
        };
        if let Some((_, due)) = due {
            act(&harness, due);
        }
    });
    for down in lane_down_for {
        assert!(catch_unwind(AssertUnwindSafe(|| works(&harness))).is_err());
        harness.clock.advance(down);
    }
    works(&harness);
    harness.clock.clear_on_sleep();
    assert_eq!(
        starts_of(&harness, "claude").len(),
        1,
        "one session, however often its lane was killed"
    );
    let (note, ended_at): (String, i64) = harness
        .sql()
        .query_row(
            "SELECT unit.note, job.ended_at FROM transition AS unit, job
             WHERE unit.machine = 'unit' AND unit.event = 'finish' ORDER BY job.id LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    Ended {
        note: note.strip_prefix("finished: ").unwrap().to_owned(),
        at_minute: minutes(start, Timestamp::from_millisecond(ended_at).unwrap()),
    }
}

fn goes_on_and_submits(timeline: &[(i64, Act)]) {
    let ended = a_session_that(timeline);
    assert_eq!(
        ended.note, "submitted: worked to the end",
        "it ended at minute {}",
        ended.at_minute
    );
}

fn is_stopped(timeline: &[(i64, Act)], after_minute: i64) -> String {
    let ended = a_session_that(timeline);
    assert!(
        (after_minute..=after_minute + 2).contains(&ended.at_minute),
        "stopped at minute {}, not {after_minute}: {}",
        ended.at_minute,
        ended.note
    );
    ended.note
}

#[test]
fn a_session_that_works_10_minutes_and_waits_100_for_its_check_goes_on_and_submits() {
    goes_on_and_submits(&[
        (10, Act::StartsTheCheck),
        (110, Act::TheCheckEnds),
        (115, Act::Submits),
    ]);
}

#[test]
fn the_time_a_check_waits_for_room_is_left_out_as_the_time_it_runs_is() {
    let asks = Act::AsksWithNoRoomFor(SignedDuration::from_mins(20));
    goes_on_and_submits(&[
        (10, asks),
        (31, asks),
        (52, asks),
        (73, asks),
        (94, asks),
        (115, Act::StartsTheCheck),
        (120, Act::TheCheckEnds),
        (125, Act::Submits),
    ]);
}

#[test]
fn a_session_that_works_91_minutes_is_stopped_though_a_check_ran_for_10_more() {
    let note = is_stopped(&[(5, Act::StartsTheCheck), (15, Act::TheCheckEnds)], 100);
    assert_eq!(note, PAST_ITS_OWN_LIMIT);
}

#[test]
fn a_job_the_session_started_still_counts_against_it() {
    assert_eq!(is_stopped(&[(5, Act::StartsAJob)], 90), PAST_ITS_OWN_LIMIT);
}

#[test]
fn a_session_that_never_stops_asking_for_checks_is_stopped_at_the_bound_on_the_whole_session() {
    let whole = lane::whole_session_limit(OWN_LIMIT, &ninety_minutes().may_run);
    let asks: Vec<(i64, Act)> = (0..whole.as_mins())
        .step_by(100)
        .map(|minute| (minute + 1, Act::RestartsTheCheck))
        .collect();
    let note = is_stopped(&asks, whole.as_mins());
    assert_eq!(
        note,
        format!("lost: {}", lane::session_past_its_limit(whole, OWN_LIMIT))
    );
    assert!(note.contains("for the whole session"), "{note}");
}

const KILLED_TWICE: [(i64, Act); 5] = [
    (10, Act::AsksWithNoRoomFor(SignedDuration::from_mins(20))),
    (31, Act::StartsTheCheck),
    (40, Act::TheLaneIsKilledFor(SignedDuration::from_mins(5))),
    (71, Act::TheCheckEnds),
    (80, Act::TheLaneIsKilledFor(SignedDuration::from_mins(5))),
];

#[test]
fn what_was_left_out_before_the_lane_was_killed_is_still_left_out_when_it_starts_again() {
    let mut timeline = KILLED_TWICE.to_vec();
    timeline.push((145, Act::Submits));
    goes_on_and_submits(&timeline);
}

#[test]
fn a_lane_started_again_leaves_out_no_more_than_the_checks_took() {
    assert_eq!(is_stopped(&KILLED_TWICE, 150), PAST_ITS_OWN_LIMIT);
}
