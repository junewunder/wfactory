#![allow(clippy::panic)]

mod support;

use support::{ask, check};
use test_factory::{Answer, Session, World, rehearse};
use wf::{Check, Cx, Factory, Keyed, Outcome, RunCheck, Said, Stop, Unit, Verdict, WhenRedAtBase};

const KIND: &str = "change";
const GATE: &str = "tests";
const LANDING: &str = "whole";

fn gate_with(cx: &mut Cx<'_>, unit: &Unit, gate: RunCheck) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        panic!("the planned session is done");
    };
    let note = match cx.check(&workspace, &candidate, &[Check::Run(gate)])? {
        Verdict::Fail(findings) => format!("failed: {}", findings.why),
        Verdict::NoVerdict { why, .. } => format!("no verdict: {why}"),
        Verdict::Pass(checked) => {
            let landing = [Check::Run(check(LANDING, None))];
            match cx.land(&workspace, checked, &landing)? {
                Ok(landed) => return Ok(Outcome::Landed(landed)),
                Err(refusal) => format!("refused: {}", refusal.name()),
            }
        }
    };
    Ok(Outcome::Finished { note })
}

fn gates(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    gate_with(cx, unit, check(GATE, None))
}

fn lets_a_red_base_through(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    gate_with(cx, unit, check(GATE, Some(WhenRedAtBase::SameExit)))
}

fn lets_a_red_base_through_in_a_tree_of_its_own(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let keyed = RunCheck {
        keyed: Some(Keyed::reads(["greeting"])?),
        ..check(GATE, Some(WhenRedAtBase::SameExit))
    };
    gate_with(cx, unit, keyed)
}

fn settles_as(program: wf::Program, plan: impl FnOnce(&mut World), ends: &str) {
    rehearse(
        || Factory::new("changes").program(KIND, program),
        |world| {
            world.add_file("greeting", "helo");
            world.add_unit(KIND, "Greet", "Write a greeting.");
            world.session(Session::new().writes("greeting", "hello").done("wrote it"));
            world.check(LANDING, [Answer::passes()]);
            plan(world);
            world.run_lanes();
            let settled = world.settled();
            assert_eq!(settled.len(), 1, "{settled:?}");
            assert!(settled[0].contains(ends), "{settled:?}");
        },
    );
}

#[test]
fn a_check_that_gave_no_verdict_gets_its_next_answer_when_it_is_run_again() {
    settles_as(
        gates,
        |world| world.check(GATE, [Answer::exits(75, "no room"), Answer::passes()]),
        "landed",
    );
}

#[test]
fn a_check_that_judges_the_tree_is_asked_about_the_base_too() {
    settles_as(
        lets_a_red_base_through,
        |world| world.check_judges(GATE, |_| Answer::fails("red")),
        "landed",
    );
}

#[test]
fn a_check_answered_in_turn_passes_at_the_base_and_keeps_its_next_answer() {
    settles_as(
        lets_a_red_base_through,
        |world| world.check(GATE, [Answer::fails("red"), Answer::passes()]),
        "failed: exit 1",
    );
}

#[test]
fn a_check_can_be_said_to_fail_at_the_base() {
    settles_as(
        lets_a_red_base_through,
        |world| {
            world.check(GATE, [Answer::fails("red")]);
            world.check_at_base(GATE, Answer::fails("red"));
        },
        "landed",
    );
}

#[test]
fn a_check_with_a_tree_of_its_own_is_answered_for_at_the_base_as_any_other() {
    settles_as(
        lets_a_red_base_through_in_a_tree_of_its_own,
        |world| {
            world.check(GATE, [Answer::fails("red")]);
            world.check_at_base(GATE, Answer::exits(2, "red in another way"));
        },
        "there with exit 2",
    );
}

#[test]
fn a_landing_check_that_is_red_at_the_base_too_says_the_branch_is_broken() {
    settles_as(
        gates,
        |world| {
            world.check(GATE, [Answer::passes()]);
            world.check(LANDING, [Answer::fails("red")]);
            world.check_at_base(LANDING, Answer::fails("red"));
        },
        "refused: branch_broken",
    );
}
