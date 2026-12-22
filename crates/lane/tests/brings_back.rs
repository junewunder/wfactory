#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Cx, LanderOf, Mode, Outcome, Program, Programs, Stop};
use machines::unit::State;
use support::{
    DROPPED, GREETING, Harness, KEEPS_ITS_OWN, LETS_THROUGH, SessionPlan, exited, fix_and_hand_off,
    fix_and_land, lands_what_will_be_dropped, moves_the_branch_back, outcome_of_land,
    owner_runs_and_requeues, remote_file, remote_holds, stuck_for,
};
use tracker::{NewUnit, Tracker, Unit, UnitId};

fn add(harness: &Harness, starts_from: Option<&str>) -> UnitId {
    harness.check_ends("suite", vec![exited(0)]);
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "fix the greeting",
                body: "Make the greeting say hello, world.",
                kind: "unit",
                needs: &[],
                starts_from,
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn works(harness: &Harness, program: Program) {
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lane::work(
        &mut setup,
        &Programs::new().with("unit", program),
        Mode::Once,
    )
    .unwrap();
}

fn lander_lands(harness: &Harness) -> &'static str {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled =
        lane::land_queue(&mut setup, lane::serial, &LanderOf::Branch, Mode::Once).unwrap();
    settled[0].outcome_name()
}

fn done(harness: &Harness, id: UnitId, holds_the_dropped: bool) {
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    assert_eq!(unit.state, State::Done);
    assert_eq!(remote_file(harness, GREETING), "hello, world");
    assert_eq!(remote_holds(harness, DROPPED), holds_the_dropped);
}

fn moved_back_while_it_works(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (workspace, checked) = match support::fix_and_gate(cx, unit)? {
        Ok(gated) => gated,
        Err(outcome) => return Ok(outcome),
    };
    if cx.attempt() == 1 {
        let origin = support::git(&workspace.path, &["remote", "get-url", "origin"]);
        moves_the_branch_back(origin.as_ref());
    }
    let checks = support::landing_checks();
    Ok(outcome_of_land(cx.land(&workspace, checked, &checks)?))
}

#[test]
fn a_lane_whose_branch_moved_back_stops_for_the_owner_and_lands_only_its_own_work_after() {
    let harness = Harness::new();
    let dropped = lands_what_will_be_dropped(&harness);
    let id = add(&harness, None);
    works(&harness, moved_back_while_it_works);
    let why = stuck_for(&harness, id, &dropped);
    owner_runs_and_requeues(&harness, id, &why, KEEPS_ITS_OWN);
    works(&harness, moved_back_while_it_works);
    done(&harness, id, false);
}

#[test]
fn the_lander_stops_a_candidate_that_would_bring_a_commit_back_and_lands_the_cleaned_one() {
    let harness = Harness::new();
    let dropped = lands_what_will_be_dropped(&harness);
    let id = add(&harness, None);
    works(&harness, fix_and_hand_off);
    moves_the_branch_back(&harness.origin);
    assert_eq!(lander_lands(&harness), "brings_back");
    let why = stuck_for(&harness, id, &dropped);
    owner_runs_and_requeues(&harness, id, &why, KEEPS_ITS_OWN);
    works(&harness, fix_and_hand_off);
    assert_eq!(lander_lands(&harness), "landed");
    done(&harness, id, false);
}

#[test]
fn a_unit_started_from_a_dropped_commit_lands_with_it_once_the_owner_lets_it_through() {
    let harness = Harness::new();
    let dropped = lands_what_will_be_dropped(&harness);
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    let as_a_fresh_clone_has_none = ".git/logs/refs/remotes/origin/main";
    std::fs::remove_file(harness.root.join(as_a_fresh_clone_has_none)).unwrap();
    moves_the_branch_back(&harness.origin);
    let id = add(&harness, Some(&dropped));
    works(&harness, fix_and_land);
    let why = stuck_for(&harness, id, &dropped);
    owner_runs_and_requeues(&harness, id, &why, LETS_THROUGH);
    works(&harness, fix_and_land);
    done(&harness, id, true);
}

#[test]
fn letting_a_dropped_commit_through_covers_no_commit_dropped_later() {
    let harness = Harness::new();
    let first = lands_what_will_be_dropped(&harness);
    support::push_elsewhere(&harness.origin, "second.txt", "another bad landing");
    let second = support::remote_head(&harness);
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    moves_the_branch_back(&harness.origin);
    let id = add(&harness, Some(&second));
    works(&harness, fix_and_hand_off);
    assert_eq!(lander_lands(&harness), "brings_back");
    let (_, events) = Tracker::new(&mut harness.store()).show(id).unwrap();
    let why = events.last().unwrap().note.clone();
    assert!(why.contains(&second) && !why.contains(&format!("{first} ")));
    owner_runs_and_requeues(&harness, id, &why, LETS_THROUGH);
    works(&harness, fix_and_hand_off);
    moves_the_branch_back(&harness.origin);
    assert_eq!(lander_lands(&harness), "brings_back");
    let why = stuck_for(&harness, id, &first);
    assert!(!why.contains(&format!("{second} ")), "{why}");
}
