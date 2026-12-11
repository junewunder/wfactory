#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Handing, Outcome, Settle, Stop, Submitted};
use machines::unit::State;
use support::{
    Answer, GREETING, Harness, SESSION_BRANCH, fix_and_hand_off, git, ref_of, remote_head,
};
use tracker::Tracker;

fn add(harness: &Harness) -> tracker::UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn the_owners_session_works_in_its_own_checkout_and_the_gate_judges_its_commit() {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    harness.session_answers(
        &taken,
        vec![
            Answer::Writes("hello, world"),
            Answer::Says(Submitted::Done),
        ],
    );
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    let Ok(Outcome::HandedOff(handed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(matches!(settled.settle, Settle::HandedOff { .. }));
    let session_head = git(&taken.checkout, &["rev-parse", "HEAD"]);
    assert_eq!(handed.commit(), session_head);
    assert_eq!(
        ref_of(&harness, &lane::candidate_ref(id, 1)).as_deref(),
        Some(session_head.as_str())
    );
    assert_eq!(
        git(&taken.checkout, &["rev-parse", "--abbrev-ref", "HEAD"]),
        SESSION_BRANCH
    );
    assert!(ref_of(&harness, "refs/heads/wf/unit-1").is_none());
    assert!(!lane::work_tree(&harness.state_dir, id, 1).exists());
    assert_eq!(
        harness
            .os
            .starts()
            .iter()
            .filter(|spec| spec.command[0] == "claude")
            .count(),
        0,
        "the session step launched nothing"
    );
    let Handing::Running { .. } = taken.handover.now() else {
        panic!("{:?}", taken.handover.now());
    };
    let unit = harness.unit(&claim);
    assert_eq!(unit.state, State::ReadyToLand);
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(recorded["session"], "claude-test");
    assert_eq!(recorded["thread"], "test");
    assert!(recorded.get("job").is_none(), "{recorded}");
    let _ = remote_head(&harness);
}

#[test]
fn a_session_that_hands_back_or_loses_its_claim_leaves_its_tree_alone() {
    let harness = Harness::new();
    let id = add(&harness);
    let claim = harness.take(id);
    let taken = harness.owners_session();
    std::fs::write(taken.checkout.join("scratch.txt"), "the owner's own").unwrap();
    harness.session_answers(&taken, vec![Answer::Says(Submitted::Cant)]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    assert_eq!(
        std::fs::read_to_string(taken.checkout.join("scratch.txt")).unwrap(),
        "the owner's own"
    );
    assert_eq!(
        git(&taken.checkout, &["status", "--porcelain"]),
        "?? scratch.txt"
    );
    let _ = GREETING;
    let _ = Stop::ClaimLost;
}
