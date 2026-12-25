#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use lane::{
    Check, Clock, Cx, FAILED_BEFORE_FINDINGS, Merges, Mode, Outcome, PullRequest, Stop, Submitted,
    Verdict,
};
use machines::unit::State;
use pull_requests::{
    EVERY, EXPECTED, EXPECTS, Lane, add, gated, passes_the_gate, pull_request, stack_lander_round,
    stacks, unit,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, prompt_of, starts_of};
use tracker::{Tracker, Unit};

fn runs_what_failed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    cx.run_again_what_failed(|_, failure, gate| {
        assert_eq!(gate, support::greeting_checks());
        assert!(failure.contains("expected the greeting"), "{failure}");
        vec![support::check(EXPECTS, EXPECTS)]
    });
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &support::ask(&unit.body))?;
    let candidate = match support::outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let gate: Vec<Check> = support::greeting_checks();
    let checks = cx.with_what_failed(&workspace, &candidate, &gate)?;
    match cx.check(&workspace, &candidate, &checks)? {
        Verdict::Pass(checked) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate,
                ..pull_request(Merges::StackLander)
            },
        ),
        Verdict::Fail(findings) => Ok(Outcome::Cant {
            why: findings.check,
        }),
        Verdict::NoVerdict { why, .. } => Ok(Outcome::Cant { why }),
    }
}

fn opens<'h>(harness: &'h Harness, gh: &'h FakeGh) -> (Lane<'h>, tracker::UnitId) {
    stacks(harness, gh);
    let lane = Lane {
        owner_program: runs_what_failed,
        ..Lane::new(harness, gh)
    };
    let id = add(harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(gated(harness, EXPECTS), Vec::<String>::new());
    passes_the_gate(gh);
    (lane, id)
}

#[test]
fn what_failed_runs_in_the_next_attempt_too_until_a_head_that_passed_it_waits_to_land() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = opens(&harness, &gh);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    assert_eq!(stack_lander_round(&harness, &gh).sent_back, [1]);
    harness.plan(SessionPlan::says(Submitted::Cant, "not now"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(
        prompt.contains("fails the check expects") && !prompt.contains(FAILED_BEFORE_FINDINGS),
        "the base merged in alone still fails it: {prompt}"
    );
    assert_eq!(gated(&harness, EXPECTS).len(), 1);

    let again = || {
        Tracker::new(&mut harness.store())
            .requeue(id, "again", harness.clock.now())
            .unwrap();
    };
    assert_eq!(unit(&harness, id).state, State::Stuck);
    again();
    harness.plan(SessionPlan::writes("notes.txt", "tried"));
    lane.work(Mode::Once);
    assert_eq!(gated(&harness, EXPECTS).len(), 2);
    assert_eq!(
        unit(&harness, id).state,
        State::Stuck,
        "it is not handed over while what failed still fails"
    );

    again();
    support::push_elsewhere(&harness.origin, EXPECTED, "hello, world");
    harness.plan(SessionPlan::writes(EXPECTED, "hello, world"));
    lane.work(Mode::Once);
    assert_eq!(gated(&harness, EXPECTS).len(), 3);
    assert_eq!(unit(&harness, id).state, State::Waiting);

    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    assert_eq!(
        gated(&harness, EXPECTS).len(),
        3,
        "a head has passed it since, so it does not run again"
    );
}
