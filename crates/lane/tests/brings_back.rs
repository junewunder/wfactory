#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{
    Check, Clock, Cx, LanderOf, Mode, Outcome, Program, Programs, Rebase, Said, Stop, Verdict,
};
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

const ROUNDS: u32 = 3;

fn moved_back_during_its_session(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut gate = vec![Check::may_change([GREETING])?];
    gate.extend(support::greeting_checks());
    if cx.attempt() == 1 {
        let origin = support::git(&workspace.path, &["remote", "get-url", "origin"]);
        moves_the_branch_back(origin.as_ref());
        support::git(&workspace.path, &["fetch", "-q", "origin"]);
    }
    for _ in 0..ROUNDS {
        let said = cx.session(&workspace, &support::ask("fix the greeting"))?;
        let Err(Said::Done { candidate, .. }) = support::outcome_of(said) else {
            panic!("the session did not finish");
        };
        if let Verdict::Pass(checked) = cx.check(&workspace, &candidate, &gate)? {
            let checks = support::landing_checks();
            return Ok(outcome_of_land(cx.land(&workspace, checked, &checks)?));
        }
    }
    Ok(Outcome::Needs {
        question: format!("{ROUNDS} rounds did not pass the checks"),
    })
}

fn stopped_at_its_first_check(harness: &Harness) -> (UnitId, String) {
    let dropped = lands_what_will_be_dropped(harness);
    let id = add(harness, None);
    for _ in 1..ROUNDS {
        harness.plan(SessionPlan::done("hello, world"));
    }
    works(harness, moved_back_during_its_session);
    let sessions: u32 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let why = stuck_for(harness, id, &dropped);
    assert_eq!(sessions, 1, "{why}");
    let store = harness.store();
    let stuck = tracker::stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(stuck[0].cause, tracker::Cause::brings_back());
    (id, why)
}

#[test]
fn a_unit_whose_branch_moved_back_during_its_session_stops_at_its_first_check() {
    let harness = Harness::new();
    let (id, why) = stopped_at_its_first_check(&harness);
    owner_runs_and_requeues(&harness, id, &why, KEEPS_ITS_OWN);
    works(&harness, moved_back_during_its_session);
    done(&harness, id, false);
}

#[test]
fn files_of_a_dropped_commit_let_through_are_not_counted_as_the_units_own_changes() {
    let harness = Harness::new();
    let (id, why) = stopped_at_its_first_check(&harness);
    owner_runs_and_requeues(&harness, id, &why, LETS_THROUGH);
    works(&harness, moved_back_during_its_session);
    done(&harness, id, true);
}

const SECOND_ATTEMPT: &str = "second-attempt.txt";

fn rebases_then_hands_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut workspace = cx.workspace()?;
    if cx.attempt() == 2 {
        let write = ["commit", "-q", "-m", "the second attempt's work"];
        std::fs::write(workspace.path.join(SECOND_ATTEMPT), "more work").unwrap();
        support::git(&workspace.path, &["add", "-A"]);
        support::git(&workspace.path, &write);
    }
    match cx.rebase_onto_tip(&workspace)? {
        Rebase::Onto { head, onto } => (workspace.head, workspace.base) = (head, onto),
        Rebase::Conflict { onto } => panic!("conflicts with {onto}"),
    }
    let said = cx.session(&workspace, &support::ask(&unit.body))?;
    let Err(Said::Done { candidate, .. }) = support::outcome_of(said) else {
        panic!("the session did not finish");
    };
    let checks = support::greeting_checks();
    let Verdict::Pass(checked) = cx.check(&workspace, &candidate, &checks)? else {
        panic!("the gate did not pass");
    };
    let checks = support::landing_checks();
    Ok(Outcome::HandedOff(
        cx.hand_off(&workspace, checked, &checks)?,
    ))
}

fn stopped_in_the_lane_after_a_refused_candidate(harness: &Harness) -> (UnitId, String) {
    let dropped = lands_what_will_be_dropped(harness);
    let id = add(harness, None);
    works(harness, fix_and_hand_off);
    harness.check_fails_on_the_work_only("suite", 1);
    assert_eq!(lander_lands(harness), "refused");
    harness.check_ends("suite", vec![exited(0)]);
    moves_the_branch_back(&harness.origin);
    works(harness, rebases_then_hands_off);
    (id, stuck_for(harness, id, &dropped))
}

#[test]
fn a_lane_stopped_after_a_refused_candidate_keeps_the_cleaned_branch_and_not_the_candidate() {
    let harness = Harness::new();
    let (id, why) = stopped_in_the_lane_after_a_refused_candidate(&harness);
    owner_runs_and_requeues(&harness, id, &why, KEEPS_ITS_OWN);
    works(&harness, rebases_then_hands_off);
    assert_eq!(lander_lands(&harness), "landed");
    done(&harness, id, false);
    assert!(remote_holds(&harness, SECOND_ATTEMPT));
}

#[test]
fn letting_a_lane_through_after_a_refused_candidate_keeps_the_stopped_attempts_work() {
    let harness = Harness::new();
    let (id, why) = stopped_in_the_lane_after_a_refused_candidate(&harness);
    owner_runs_and_requeues(&harness, id, &why, LETS_THROUGH);
    works(&harness, rebases_then_hands_off);
    assert_eq!(lander_lands(&harness), "landed");
    done(&harness, id, true);
    assert!(remote_holds(&harness, SECOND_ATTEMPT));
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
fn a_unit_with_nothing_of_its_own_yet_is_moved_to_the_tip_by_the_commands_and_lands() {
    let harness = Harness::new();
    let dropped = lands_what_will_be_dropped(&harness);
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    moves_the_branch_back(&harness.origin);
    let id = add(&harness, Some(&dropped));
    works(&harness, rebases_then_hands_off);
    let why = stuck_for(&harness, id, &dropped);
    owner_runs_and_requeues(&harness, id, &why, KEEPS_ITS_OWN);
    let branch = support::git(&harness.root, &["rev-parse", &harness.store_branch(1)]);
    assert_eq!(branch, support::remote_head(&harness));
    works(&harness, rebases_then_hands_off);
    assert_eq!(lander_lands(&harness), "landed");
    done(&harness, id, false);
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
