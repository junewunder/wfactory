use lane::{Settled, Submitted};
use tracker::UnitId;

use super::support::{Answer, GREETING, SessionPlan, exited};
use super::{FAILED, Factory, GATE, GIVEN, PASSED, codex_writes, maintain, passes};
use wf::{Outcome, Stop, UnitState};

const UNIT: UnitId = UnitId(1);

fn waits_after_a_session_took_it(checks: &str) -> Factory {
    let factory = Factory::new(&[], None);
    std::fs::write(factory.gh_state.join("checks"), checks).unwrap();
    let harness = &factory.harness;
    let claim = harness.take(UNIT);
    let taken = harness.owners_session();
    harness.session_answers(
        &taken,
        vec![
            Answer::Writes("hello, world"),
            Answer::Says(Submitted::Done),
        ],
    );
    factory.session(passes());
    let settled = factory.with_setup(|setup| {
        setup.taken_by = Some(taken);
        lane::run(setup, maintain, &claim)
    });
    assert!(
        matches!(settled.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, UnitState::Waiting);
    assert_eq!(factory.asked(), ["claude"], "only the review is started");
    factory
}

fn a_lane_lands_it(factory: &Factory) -> Vec<Settled> {
    GIVEN.with_borrow_mut(|given| given.as_mut().unwrap().1 = codex_writes(100));
    let settled = factory.work();
    assert!(
        matches!(
            settled.last().map(|last| &last.ended),
            Some(Ok(Outcome::Landed(_)))
        ),
        "{settled:?}"
    );
    let (unit, _) = tracker::Tracker::new(&mut factory.harness.store())
        .show(UNIT)
        .unwrap();
    assert_eq!((unit.state, unit.attempt), (UnitState::Done, 1));
    settled
}

#[test]
fn a_lane_with_a_codex_share_finishes_a_unit_a_session_took_once_its_pull_request_landed() {
    let factory = waits_after_a_session_took_it(PASSED);
    a_lane_lands_it(&factory);
    assert_eq!(factory.asked(), ["claude"], "the landing asks nobody");
}

#[test]
fn a_lane_with_a_codex_share_repairs_a_pull_request_sent_back_to_a_unit_a_session_took() {
    let factory = waits_after_a_session_took_it(FAILED);
    let fixed = "hello, world!";
    let checks = factory.gh_state.join("checks");
    factory.harness.check_does(GATE, move |spec| {
        if std::fs::read_to_string(spec.dir.join(GREETING)).unwrap() == fixed {
            std::fs::write(&checks, PASSED).unwrap();
        }
        vec![exited(0)]
    });
    factory.session(SessionPlan::done(fixed)).session(passes());
    a_lane_lands_it(&factory);
    assert_eq!(
        factory.asked(),
        ["claude"; 3],
        "the attempt keeps the worker it began with for the repair and its review"
    );
}
