#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Cx, Error, Outcome, Settle, Stop, candidate_ref};
use machines::unit::State;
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
    let unit = harness.unit(&claim);
    assert_eq!(
        (unit.state, unit.holder, unit.candidate),
        (State::ReadyToLand, None, Some(handed.candidate()))
    );
    let candidates = Tracker::new(&mut harness.store())
        .candidates(claim.unit.id)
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
        ref_of(&harness, &candidate_ref(claim.unit.id, 1)).as_deref(),
        Some(handed.commit())
    );
    assert_eq!(
        ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))).as_deref(),
        Some(handed.commit())
    );
    assert!(!lane::work_tree(&harness.state_dir, claim.unit.id, 1).exists());
}

#[test]
fn a_work_tree_that_moved_past_the_checked_commit_is_not_handed_off() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate(&mut cx, &claim.unit).unwrap().unwrap();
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
    assert_eq!(harness.unit(&claim).state, State::Claimed);
    assert!(ref_of(&harness, &candidate_ref(claim.unit.id, 1)).is_none());
}

#[test]
fn a_hand_off_after_the_claim_was_lost_writes_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate(&mut cx, &claim.unit).unwrap().unwrap();
    harness.clock.advance(support::TTL * 2);
    harness.expire();
    let refused = cx.hand_off(&workspace, checked, &[]);
    assert!(matches!(refused, Err(Stop::ClaimLost)), "{refused:?}");
    drop(cx);
    assert!(
        Tracker::new(&mut harness.store())
            .candidates(claim.unit.id)
            .unwrap()
            .is_empty()
    );
}

fn starts_a_job_while_landing(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let workspace = cx.workspace_to_land()?;
                cx.start(
                    &workspace,
                    lane::Run {
                        name: String::from("score"),
                        command: vec![String::from("score")],
                        time_limit: jiff::SignedDuration::from_mins(5),
                        memory_max: None,
                        memory_needed: None,
                        slots: Vec::new(),
                    },
                )?;
                Err(Stop::Recalled)
            })
        })
        .collect()
}

#[test]
fn a_landing_that_starts_a_job_is_refused_and_starts_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.check_ends("suite", vec![support::exited(0)]);
    let mut store = harness.store();
    lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_off,
        &claim,
    );
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let landed =
        lane::land_queue(&mut setup, starts_a_job_while_landing, lane::Mode::Once).unwrap();
    let error = format!("{:?}", landed[0]);
    assert!(
        error.contains("LandingStartsNoJob"),
        "the landing was refused: {error}"
    );
    assert!(support::starts_of(&harness, "score").is_empty());
}

fn lands_in(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
    tree: fn(&mut Cx<'_>) -> Result<lane::Workspace, Stop>,
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                tree(cx)?;
                Err(Stop::Recalled)
            })
        })
        .collect()
}

fn lands_in_a_claims_tree(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    lands_in(desk, entries, |cx| cx.workspace())
}

fn lands_in_a_tree_at_the_tip(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    lands_in(desk, entries, |cx| cx.workspace_at_tip())
}

#[test]
fn a_landing_that_asks_for_a_claims_tree_is_pointed_to_the_tree_to_land() {
    for (lander, asked) in [
        (lands_in_a_claims_tree as lane::Lander, "cx.workspace()"),
        (lands_in_a_tree_at_the_tip, "cx.workspace_at_tip()"),
    ] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan::done("hello, world"));
        harness.check_ends("suite", vec![support::exited(0)]);
        let mut store = harness.store();
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_hand_off,
            &claim,
        );
        let branch = ref_of(
            &harness,
            &format!("refs/heads/{}", harness.branch(claim.unit.id.0)),
        );
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        let landed = lane::land_queue(&mut setup, lander, lane::Mode::Once).unwrap();
        let note = landed[0].note();
        assert!(
            note.contains("cx.workspace_to_land()") && note.contains(asked),
            "{asked} in a landing was refused: {note}"
        );
        assert_eq!(
            ref_of(
                &harness,
                &format!("refs/heads/{}", harness.branch(claim.unit.id.0))
            ),
            branch
        );
    }
}
