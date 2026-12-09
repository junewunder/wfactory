#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Cx, Error, Outcome, Settle, Stop, candidate_ref};
use machines::task::State;
use support::{Harness, SessionPlan, fix_and_gate, fix_and_hand_off, ref_of, remote_head};
use tracker::Tracker;

#[test]
fn a_hand_off_pins_the_candidate_records_it_and_lands_nothing() {
    let harness = Harness::new();
    let before = remote_head(&harness);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_off,
        &claim,
    );
    let Ok(Outcome::HandedOff(handed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(matches!(settled.settle, Settle::HandedOff { .. }));
    assert!(matches!(settled.wrote, Ok(None)), "{settled:?}");
    assert_eq!(settled.outcome_name(), "handed_off");
    assert_eq!(remote_head(&harness), before);
    let task = harness.task(&claim);
    assert_eq!(
        (task.state, task.holder, task.candidate),
        (State::ReadyToLand, None, Some(handed.candidate()))
    );
    let candidates = Tracker::new(&mut harness.store())
        .candidates(claim.task.id)
        .unwrap();
    let recorded = &candidates[0];
    assert_eq!(recorded.commit, handed.commit());
    assert_eq!(recorded.base, before);
    let names: Vec<&str> = recorded
        .checks
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["greeting", "suite"]);
    assert_eq!(recorded.checked["commit"], handed.commit());
    assert_eq!(
        ref_of(&harness, &candidate_ref(claim.task.id, 1)).as_deref(),
        Some(handed.commit())
    );
    assert_eq!(
        ref_of(&harness, "refs/heads/wf/task-1").as_deref(),
        Some(handed.commit())
    );
    assert!(!lane::work_tree(&harness.state_dir, claim.task.id, 1).exists());
}

#[test]
fn a_work_tree_that_moved_past_the_checked_commit_is_not_handed_off() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate(&mut cx, &claim.task).unwrap().unwrap();
    std::fs::write(workspace.path.join("stray.txt"), "unchecked").unwrap();
    let refused = cx.hand_off(&workspace, checked, &[]);
    assert!(
        matches!(
            refused,
            Err(Stop::Broken(Error::NotLandable { clean: false, .. }))
        ),
        "{refused:?}"
    );
    drop(cx);
    assert_eq!(harness.task(&claim).state, State::Claimed);
    assert!(ref_of(&harness, &candidate_ref(claim.task.id, 1)).is_none());
}

#[test]
fn a_hand_off_after_the_claim_was_lost_writes_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate(&mut cx, &claim.task).unwrap().unwrap();
    harness.clock.advance(support::TTL * 2);
    harness.expire();
    let refused = cx.hand_off(&workspace, checked, &[]);
    assert!(matches!(refused, Err(Stop::ClaimLost)), "{refused:?}");
    drop(cx);
    assert!(
        Tracker::new(&mut harness.store())
            .candidates(claim.task.id)
            .unwrap()
            .is_empty()
    );
}
