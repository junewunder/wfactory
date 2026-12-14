#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use lane::{Outcome, Worker};
use machines::unit::State;
use os::Observed;
use support::{Harness, PanicsOnce, SessionPlan, effects, exited, fix_and_check, starts_of};
use tracker::Claim;

fn crash(harness: &Harness, claim: &Claim, worker: &dyn Worker) {
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        lane::run(&mut harness.setup(&mut store, worker), fix_and_check, claim)
    }));
    assert!(crashed.is_err(), "the run was meant to crash");
}

fn resume(harness: &Harness, claim: &Claim) -> lane::Settled {
    let mut store = harness.store();
    lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_check,
        claim,
    )
}

fn panic_on_first_sleep(harness: &Harness) {
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            panic!("the lane died while its session ran");
        }
    });
}

#[test]
fn a_crash_after_the_step_was_written_and_before_its_job_started_launches_exactly_one() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let worker = PanicsOnce {
        inner: harness.worker.clone(),
        armed: AtomicBool::new(true),
    };
    crash(&harness, &claim, &worker);
    assert_eq!(
        effects(&harness),
        vec![
            (1, 0, String::from("workspace"), true),
            (1, 1, String::from("session"), false),
        ]
    );
    assert!(harness.os.starts().is_empty());
    let settled = resume(&harness, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(harness.unit(&claim).state, State::Done);
}

#[test]
fn a_crash_while_the_job_runs_waits_on_that_job_and_starts_none() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    panic_on_first_sleep(&harness);
    crash(&harness, &claim, &harness.worker);
    let session = starts_of(&harness, "claude")[0].clone();
    let os = Arc::clone(&harness.os);
    let sleeps = AtomicU32::new(0);
    let name = session.name.clone();
    harness.clock.on_sleep(move |_| {
        if sleeps.fetch_add(1, Ordering::SeqCst) == 2 {
            os.set(&name, exited(0));
        }
    });
    let settled = resume(&harness, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude"), vec![session]);
}

#[test]
fn a_job_that_ended_while_nobody_watched_is_read_on_resume() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    panic_on_first_sleep(&harness);
    crash(&harness, &claim, &harness.worker);
    let session = starts_of(&harness, "claude")[0].clone();
    harness.os.set(&session.name, exited(0));
    harness.clock.clear_on_sleep();
    let settled = resume(&harness, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
}
