#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Mode, Programs};
use machines::task::State;
use store::Store;
use support::{
    Harness, STORE_ID, SessionPlan, TTL, captured, exited, fix_and_check, fix_and_hand_off,
};
use tracker::{NewTask, On, TaskId, Tracker};
use uuid::Uuid;

const IDLE: SignedDuration = SignedDuration::from_mins(7);

fn add(harness: &Harness, title: &str, needs: &[On]) -> TaskId {
    Tracker::new(&mut harness.store())
        .add_task(
            &NewTask {
                title,
                body: "Make the greeting say hello, world.",
                kind: "task",
                needs,
                starts_from: None,
                ..NewTask::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn add_gate(harness: &Harness, name: &str) -> On {
    Tracker::new(&mut harness.store())
        .add_gate(name, "The owner looked", harness.clock.now())
        .unwrap();
    On::Gate(name.to_owned())
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("task", fix_and_check),
        mode,
    )
    .unwrap()
}

fn state(harness: &Harness, id: TaskId) -> State {
    Tracker::new(&mut harness.store()).show(id).unwrap().0.state
}

fn open(db: &std::path::Path) -> Store {
    Store::open(db, Uuid::from_u128(STORE_ID)).unwrap()
}

#[test]
fn a_lane_run_once_or_until_empty_stops_when_only_the_owner_can_unblock_the_queue() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let gate = add_gate(&harness, "api-review");
        let blocked = add(&harness, "publish the API", &[gate]);
        let started = harness.clock.now();
        let (settled, capture) = captured(|| work(&harness, mode));
        assert!(settled.is_empty(), "{mode:?}: {settled:?}");
        assert_eq!(harness.clock.now(), started, "{mode:?} slept");
        assert_eq!(capture.named("lane.blocked_on_owner").len(), 1, "{mode:?}");
        assert_eq!(state(&harness, blocked), State::Queued);
    }
}

#[test]
fn a_lane_run_once_or_until_empty_waits_while_another_lane_works_what_the_queue_needs() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let needed = add(&harness, "fold the copies", &[]);
        let blocked = add(&harness, "fix the greeting", &[On::Task(needed)]);
        let other = Tracker::new(&mut harness.store())
            .claim("other", TTL, harness.clock.now())
            .unwrap()
            .unwrap();
        assert_eq!(other.task.id, needed);
        let _other_lane = lane::hold_name(&harness.state_dir, "other").unwrap();
        let db = harness.db.clone();
        let sleeps = Arc::new(AtomicU32::new(0));
        let counted = sleeps.clone();
        harness.clock.on_sleep(move |now| {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                Tracker::new(&mut open(&db))
                    .finish(needed, 1, "the other lane landed it", now)
                    .unwrap();
            }
        });
        harness.plan(SessionPlan::done("hello, world"));
        let started = harness.clock.now();
        let settled = work(&harness, mode);
        harness.clock.clear_on_sleep();
        assert_eq!(settled.len(), 1, "{mode:?}: {settled:?}");
        assert_eq!(settled[0].task, blocked);
        assert_eq!(state(&harness, blocked), State::Done, "{mode:?}");
        assert_eq!(sleeps.load(Ordering::SeqCst), 1, "{mode:?}");
        assert_eq!(
            harness.clock.now().duration_since(started),
            lane::DEFAULT_POLL,
            "{mode:?} waited one poll"
        );
    }
}

#[test]
fn a_lane_run_forever_idles_on_a_blocked_queue_and_claims_the_moment_the_gate_is_passed() {
    let harness = Harness::new();
    let gate = add_gate(&harness, "api-review");
    let blocked = add(&harness, "fix the greeting", &[gate]);
    let db = harness.db.clone();
    let slept: Arc<Mutex<Vec<(Timestamp, State)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = slept.clone();
    harness.clock.on_sleep(move |now| {
        let mut store = open(&db);
        let mut tracker = Tracker::new(&mut store);
        let then = tracker.show(blocked).unwrap().0.state;
        let sleeps = {
            let mut seen = seen.lock().unwrap();
            seen.push((now, then));
            seen.len()
        };
        if sleeps == 1 {
            tracker
                .pass_gate("api-review", "looked at it", now)
                .unwrap();
        } else if tracker.show(blocked).unwrap().0.state == State::Done {
            std::panic::panic_any(support::CRASH);
        }
    });
    harness.plan(SessionPlan::done("hello, world"));
    support::quiet_crashes();
    let started = harness.clock.now();
    let ended = catch_unwind(AssertUnwindSafe(|| {
        work(&harness, Mode::Forever { idle: IDLE })
    }));
    harness.clock.clear_on_sleep();
    assert!(ended.is_err());
    assert_eq!(state(&harness, blocked), State::Done);
    let slept = slept.lock().unwrap();
    assert_eq!(
        (slept[0].0.duration_since(started), slept[0].1),
        (IDLE, State::Queued),
        "the lane idled once on the blocked task before the gate was passed"
    );
}

#[test]
fn a_lander_run_until_empty_stops_when_only_the_owner_can_unblock_the_queue() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let gate = add_gate(&harness, "api-review");
    let first = add(&harness, "fix the greeting", &[]);
    add(&harness, "publish the API", &[gate]);
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("task", fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off");
    harness
        .clock
        .on_sleep(|_| panic!("the lander waited on a queue only the owner can unblock"));
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let landed = lane::land_queue(&mut setup, lane::serial, Mode::UntilEmpty).unwrap();
    harness.clock.clear_on_sleep();
    assert_eq!(landed.len(), 1);
    assert_eq!(landed[0].task, first);
    assert!(lane::nothing_on_its_way(&mut harness.store()).unwrap());
}
