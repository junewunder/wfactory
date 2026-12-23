#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use jobs::{Ended, JobId, Jobs};
use lane::{Clock, Cx, Mode, Outcome, Programs, Said, Stop, Submitted, Verdict};
use machines::unit::State;
use os::{Observed, Os};
use support::{
    CRASH, GREETING, Harness, PanicAt, SessionPlan, ask, check, exited, git, outcome_of,
    quiet_crashes, remote_file,
};
use tracker::{Tracker, Unit, UnitId};

const SESSION: &str = "claude";
const GATE_CHECK: &str = "gate";
const LANDING_CHECK: &str = "suite";

const COMMITTED: &str = "committed.txt";
const NOT_COMMITTED: &str = "not-committed.txt";
const FIRST_COMMIT: &str = "refs/tests/first-sessions-commit";

fn fix_and_hand_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let gate = [check("gate", GATE_CHECK)];
    let landing = [check("suite", LANDING_CHECK)];
    Ok(match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Outcome::HandedOff(cx.hand_off(&workspace, checked, &landing)?),
        Verdict::Fail(findings) => Outcome::Cant { why: findings.why },
        Verdict::NoVerdict { why, .. } => Outcome::HandedBack { why },
    })
}

fn runs_on_the_first_time(cut_short: bool) -> impl Fn() -> Vec<Observed> + Send + Sync {
    let first = AtomicBool::new(true);
    move || {
        if first.swap(false, Ordering::SeqCst) && cut_short {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        } else {
            vec![exited(0)]
        }
    }
}

fn world(in_flight: &'static str) -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    for command in [GATE_CHECK, LANDING_CHECK] {
        let runs = runs_on_the_first_time(command == in_flight);
        harness.check_does(command, move |_| runs());
    }
    let runs = runs_on_the_first_time(in_flight == SESSION);
    harness.sessions_know_their_unit(move |_, spec| {
        let then = runs();
        let done = matches!(then[..], [Observed::Ended(_)]);
        if spec.env["WF_ATTEMPT"] == "1" {
            std::fs::write(spec.dir.join(COMMITTED), "committed").unwrap();
            git(&spec.dir, &["add", COMMITTED]);
            git(&spec.dir, &["commit", "-q", "-m", "the first session"]);
            git(&spec.dir, &["update-ref", FIRST_COMMIT, "HEAD"]);
            std::fs::write(spec.dir.join(NOT_COMMITTED), "not committed").unwrap();
        }
        SessionPlan {
            greeting: done.then(|| String::from("hello, world")),
            submits: done
                .then(|| (Submitted::Done, String::from("fixed the greeting")))
                .into_iter()
                .collect(),
            then,
            ..SessionPlan::default()
        }
    });
    harness
}

fn lane_then_lander(harness: &Harness, clock: &dyn Clock) {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.checks_run_again = lane::DEFAULT_CHECKS_RUN_AGAIN;
    lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_hand_off),
        Mode::UntilEmpty,
    )
    .unwrap();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.checks_run_again = lane::DEFAULT_CHECKS_RUN_AGAIN;
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::UntilEmpty,
    )
    .unwrap();
}

fn running_job_in(db: &Path, program: &str) -> Option<JobId> {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT id FROM job WHERE state = 'running' AND json_extract(spec, '$.command[0]') = ?1",
            [program],
            |row| row.get(0).map(JobId),
        )
        .ok()
}

fn killed_at(harness: &Harness, read: Option<u32>) -> Arc<PanicAt> {
    let clock = Arc::new(PanicAt {
        inner: harness.clock.clone(),
        calls: AtomicU32::new(0),
        at: read,
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| lane_then_lander(harness, &*clock)));
    assert!(crashed.is_err(), "nothing killed the lane or the lander");
    clock
}

fn first_clock_read_while_running(in_flight: &'static str) -> u32 {
    let harness = world(in_flight);
    let db = harness.db.clone();
    harness.clock.on_sleep(move |_| {
        if running_job_in(&db, in_flight).is_some() {
            std::panic::panic_any(CRASH);
        }
    });
    killed_at(&harness, None).calls.load(Ordering::SeqCst)
}

fn every_job_goes_with_the_machine(harness: &Harness) {
    for name in harness.os.names("").unwrap() {
        harness.os.set(&name, Observed::Absent);
    }
}

fn restarted_while_running(in_flight: &'static str) -> Harness {
    quiet_crashes();
    let read = first_clock_read_while_running(in_flight);
    let harness = world(in_flight);
    killed_at(&harness, Some(read));
    let job = running_job_in(&harness.db, in_flight).unwrap();
    every_job_goes_with_the_machine(&harness);
    lane_then_lander(&harness, &*harness.clock);
    let (job, _) = Jobs::new(&mut harness.store(), &*harness.os)
        .show(job)
        .unwrap();
    assert_eq!(
        job.ending.unwrap().ended,
        Ended::Lost {
            why: String::from("vanished")
        }
    );
    harness
}

fn assert_landed_once_with_the_first_sessions_work(harness: &Harness) {
    let lands: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'unit' AND event = 'land'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(lands, 1);
    git(&harness.root, &["fetch", "-q", "origin"]);
    git(
        &harness.root,
        &["merge-base", "--is-ancestor", FIRST_COMMIT, "origin/main"],
    );
    for (file, content) in [
        (COMMITTED, "committed"),
        (NOT_COMMITTED, "not committed"),
        (GREETING, "hello, world"),
    ] {
        assert_eq!(remote_file(harness, file), content);
    }
    let starts = harness.os.starts();
    let names: BTreeSet<_> = starts.iter().map(|spec| &spec.name).collect();
    assert_eq!(names.len(), starts.len(), "a job name was used twice");
}

#[derive(Debug, PartialEq, Eq)]
struct Cost {
    attempt: u32,
    put_backs: u32,
    sessions: usize,
    gate_checks: usize,
    landing_checks: usize,
}

fn cost(harness: &Harness) -> Cost {
    let mut store = harness.store();
    let tracker = Tracker::new(&mut store);
    let unit = tracker.show(UnitId(1)).unwrap().0;
    assert_eq!(unit.state, State::Done);
    let candidates = tracker.candidates(UnitId(1)).unwrap();
    let [landed] = &candidates[..] else {
        panic!("not one candidate: {candidates:?}");
    };
    assert_eq!(landed.landed, Some(support::remote_head(harness)));
    let started = |program| support::starts_of(harness, program).len();
    Cost {
        attempt: unit.attempt,
        put_backs: landed.put_backs,
        sessions: started(SESSION),
        gate_checks: started(GATE_CHECK),
        landing_checks: started(LANDING_CHECK),
    }
}

#[test]
fn a_restart_while_a_session_runs_costs_an_attempt_and_keeps_the_sessions_work() {
    let harness = restarted_while_running(SESSION);
    assert_landed_once_with_the_first_sessions_work(&harness);
    assert_eq!(
        cost(&harness),
        Cost {
            attempt: 2,
            put_backs: 0,
            sessions: 2,
            gate_checks: 1,
            landing_checks: 1,
        }
    );
}

#[test]
fn a_restart_while_a_gate_check_runs_costs_only_another_run_of_it() {
    let harness = restarted_while_running(GATE_CHECK);
    assert_landed_once_with_the_first_sessions_work(&harness);
    assert_eq!(
        cost(&harness),
        Cost {
            attempt: 1,
            put_backs: 0,
            sessions: 1,
            gate_checks: 2,
            landing_checks: 1,
        }
    );
}

#[test]
fn a_restart_while_a_landing_check_runs_costs_only_another_run_of_it() {
    let harness = restarted_while_running(LANDING_CHECK);
    assert_landed_once_with_the_first_sessions_work(&harness);
    assert_eq!(
        cost(&harness),
        Cost {
            attempt: 1,
            put_backs: 0,
            sessions: 1,
            gate_checks: 1,
            landing_checks: 2,
        }
    );
}
