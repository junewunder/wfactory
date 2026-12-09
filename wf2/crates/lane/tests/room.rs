#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::Jobs;
use lane::{Clock, Cx, Said};
use os::Memory;
use support::{Harness, SessionPlan, ask, captured};
use tracker::Tracker;

const GIB: u64 = 1 << 30;

fn gib(n: u64) -> Memory {
    Memory::Known { bytes: n * GIB }
}

#[test]
fn a_session_that_needs_more_than_is_left_waits_with_its_claim_kept_and_starts_when_room_appears() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.os.set_available(gib(5));
    let room_at = harness.clock.now() + SignedDuration::from_hours(2);
    let os = harness.os.clone();
    harness.clock.on_sleep(move |now| {
        if now >= room_at {
            os.set_available(gib(20));
        }
    });
    let (said, capture) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(5);
        asked.memory_needed = Some(10 * GIB);
        cx.session(&workspace, &asked).unwrap()
    });
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let mut store = harness.store();
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].launched_at, room_at);
    assert_eq!(jobs[0].spec.memory_needed, Some(10 * GIB));
    let task = Tracker::new(&mut store).show(claim.task.id).unwrap().0;
    assert_eq!(task.attempt, claim.attempt);
    assert_eq!(task.holder.as_deref(), Some("lane"));
    assert!(
        task.lease_until.unwrap() > room_at,
        "the lease ran out while the step waited: {:?}",
        task.lease_until
    );
    let waits = capture.named("job.waits_for_room");
    assert_eq!(waits.len(), 12, "once at first, then every ten minutes");
    assert_eq!(waits[0]["needed"], (10 * GIB).to_string());
    assert_eq!(waits[0]["available"], (5 * GIB).to_string());
    assert_eq!(waits[0]["reserve"], (3 * GIB).to_string());
    assert_eq!(waits[0]["left"], (2 * GIB).to_string());
    assert_eq!(waits[0]["waited_ms"], "0");
    assert_eq!(waits[11]["waited_ms"], "6600000");
    let found = capture.named("job.found_room");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["waited_ms"], "7200000");
    assert_eq!(found[0]["job"], jobs[0].id.0.to_string());
}

#[test]
fn a_session_with_no_need_starts_at_once_whatever_is_available() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let started = harness.clock.now();
    let (said, capture) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.session(&workspace, &ask("fix it")).unwrap()
    });
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let mut store = harness.store();
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs[0].launched_at, started);
    assert!(capture.named("job.waits_for_room").is_empty());
    assert!(capture.named("job.found_room").is_empty());
}
