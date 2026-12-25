#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{Cause, FACTORY_ACTOR, Tracker, UnitId};
use wf::{UnitEvent, UnitState};

#[expect(
    clippy::disallowed_methods,
    reason = "the binary reads the wall clock, so the test dates its rows by it too"
)]
fn minutes_ago(minutes: i64) -> Timestamp {
    Timestamp::now() - SignedDuration::from_mins(minutes)
}

fn with<T>(state_dir: &Path, work: impl FnOnce(&mut Tracker<'_>) -> T) -> T {
    let path = state_dir.join("state.db");
    let mut store = Store::open(&path, uuid::Uuid::from_u128(1)).unwrap();
    work(&mut Tracker::new(&mut store))
}

fn sticks_on_network(state_dir: &Path, unit: UnitId, minutes: i64) {
    with(state_dir, |tracker| {
        let at = minutes_ago(minutes);
        let claim = tracker
            .claim("lane", SignedDuration::from_mins(5), at)
            .unwrap()
            .unwrap();
        tracker
            .escalate_with_cause(unit, claim.attempt, "it failed", Cause::Network, at)
            .unwrap();
    });
}

fn state_after_a_run(state_dir: &Path, unit: UnitId) -> UnitState {
    let ran = support::wfactory(state_dir)
        .args(["schedule", "run", "requeue-passing-faults"])
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    with(state_dir, |tracker| tracker.show(unit).unwrap().0.state)
}

#[test]
fn the_scheduled_function_counts_its_requeues_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let unit = with(state_dir, |tracker| {
        tracker.add("fetch", "", "issue", minutes_ago(200)).unwrap()
    });
    for due in [11, 21, 41] {
        sticks_on_network(state_dir, unit, due);
        assert_eq!(state_after_a_run(state_dir, unit), UnitState::Queued);
    }
    sticks_on_network(state_dir, unit, 100);
    assert_eq!(state_after_a_run(state_dir, unit), UnitState::Stuck);
    let transitions = with(state_dir, |tracker| tracker.show(unit).unwrap().1);
    let requeued_by: Vec<&str> = transitions
        .iter()
        .filter(|moved| moved.event == UnitEvent::Requeue)
        .map(|moved| moved.actor.as_str())
        .collect();
    assert_eq!(requeued_by, [FACTORY_ACTOR; 3]);
}

#[test]
fn show_counts_the_attempts_left_from_the_factorys_own_limit() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let unit = with(state_dir, |tracker| {
        tracker.add("fetch", "", "issue", minutes_ago(200)).unwrap()
    });
    sticks_on_network(state_dir, unit, 100);
    let ran = support::wfactory(state_dir)
        .args(["--json", "tracker", "show", &unit.to_string()])
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let shown: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap();
    let attempts = &shown["attempts"];
    assert_eq!(attempts["allowed"], tracker::DEFAULT_MAX_ATTEMPTS);
    assert_eq!(attempts["left"], tracker::DEFAULT_MAX_ATTEMPTS - 1);
    assert_eq!(attempts["counted_since"], "added");
}
