#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::Cell;

use lane::{Check, Cx, Outcome, RunCheck, Said, Settle, Stop, Verdict};
use machines::unit::State;
use support::{Harness, SessionPlan, ask, captured, exited, run_check, starts_of};
use tracker::Unit;

const CHECKS_DIR: &str = "checks";
const NEW_CHECK: &str = "checks/new.sh";

fn checks_in(workspace: &lane::Workspace) -> Result<Vec<String>, std::io::Error> {
    let dir = workspace.path.join(CHECKS_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn checks_named(names: &[String]) -> Vec<RunCheck> {
    names
        .iter()
        .map(|name| run_check(name, &format!("sh {CHECKS_DIR}/{name}")))
        .collect()
}

fn adds_a_check() -> SessionPlan {
    SessionPlan::writes(NEW_CHECK, "exit 0\n")
}

fn observed_checks(cx: &mut Cx<'_>, unit: &Unit, listings: &Cell<u32>) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let listed = cx.observe(&workspace, "checks", |workspace| {
        listings.set(listings.get() + 1);
        checks_in(workspace)
    })?;
    let mut asked = ask(&unit.body);
    asked.may_run = checks_named(&listed);
    let Said::Done { candidate, .. } = cx.session(&workspace, &asked)? else {
        return Ok(Outcome::HandedBack {
            why: String::from("the session did not finish"),
        });
    };
    let gate_checks = cx.observe(&workspace, "gate", checks_in)?;
    let gate: Vec<Check> = checks_named(&gate_checks)
        .into_iter()
        .map(Check::Run)
        .collect();
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::Finished {
            note: format!(
                "the session might run [{}], the gate ran [{}]",
                listed.join(", "),
                checked.checks().join(", ")
            ),
        }),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn live_checks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let listed = checks_in(&workspace).map_err(|error| Stop::ObserveFailed {
        name: String::from("checks"),
        why: error.to_string(),
    })?;
    let mut asked = ask(&unit.body);
    asked.may_run = checks_named(&listed);
    cx.session(&workspace, &asked)?;
    Ok(Outcome::Finished {
        note: String::from("the session ran"),
    })
}

const BOTH_RUNS: &str = "the session might run [], the gate ran [new.sh]";

#[test]
fn a_replay_after_the_session_added_a_check_runs_the_session_once_and_the_gate_runs_the_new_check()
{
    let harness = Harness::new();
    let claim = harness.claim("add a check");
    harness.plan(adds_a_check());
    harness.check_ends("sh checks/new.sh", vec![exited(0)]);
    let listings = Cell::new(0);
    let mut store = harness.store();
    let first = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        observed_checks(&mut cx, &claim.unit, &listings)
    };
    assert_eq!(
        first.unwrap(),
        Outcome::Finished {
            note: String::from(BOTH_RUNS)
        }
    );
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    assert!(
        tree.join(NEW_CHECK).exists(),
        "the tree a replay starts from holds the session's new check"
    );
    let (replayed, capture) = captured(|| {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        observed_checks(&mut cx, &claim.unit, &listings)
    });
    assert_eq!(
        replayed.unwrap(),
        Outcome::Finished {
            note: String::from(BOTH_RUNS)
        },
        "the replay reads the listing the journal holds, not the tree the session wrote"
    );
    assert_eq!(listings.get(), 1, "the replay lists nothing again");
    assert_eq!(starts_of(&harness, "claude").len(), 1, "one session ran");
    assert!(capture.named("step.started").is_empty());
    assert!(capture.named("observe.ended").is_empty());
}

#[test]
fn a_replay_that_lists_checks_from_the_tree_the_session_wrote_diverges_and_names_observe() {
    let harness = Harness::new();
    let claim = harness.claim("add a check");
    harness.plan(adds_a_check());
    let mut store = harness.store();
    let first = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        live_checks(&mut cx, &claim.unit)
    };
    assert!(first.is_ok(), "{first:?}");
    let replayed = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        live_checks,
        &claim,
    );
    let Err(Stop::Diverged { seq, hint, .. }) = &replayed.ended else {
        panic!("{replayed:?}");
    };
    assert_eq!(*seq, 1);
    assert_eq!(hint, lane::ONLY_MAY_RUN_DIFFERS);
    assert!(
        matches!(&replayed.settle, Settle::Escalate { reason } if reason.ends_with("list them with cx.observe, whose replay answers with the listing it journaled")),
        "{:?}",
        replayed.settle
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    assert_eq!(starts_of(&harness, "claude").len(), 1, "no second session");
}

fn observes_nothing(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let listed: Vec<String> = cx.observe(&workspace, "checks", |_| {
        Err::<Vec<String>, _>("no listing here")
    })?;
    Ok(Outcome::Finished {
        note: listed.join(","),
    })
}

#[test]
fn a_failed_observation_is_journaled_and_stops_the_program_before_any_session() {
    let harness = Harness::new();
    let claim = harness.claim("add a check");
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            observes_nothing,
            &claim,
        )
    });
    let Err(Stop::ObserveFailed { name, why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!((name.as_str(), why.as_str()), ("checks", "no listing here"));
    assert_eq!(settled.outcome_name(), "observe_failed");
    assert!(
        matches!(&settled.settle, Settle::Escalate { reason } if reason == "observing checks failed: no listing here"),
        "{:?}",
        settled.settle
    );
    assert_eq!(capture.named("observe.failed").len(), 1);
    assert!(harness.os.starts().is_empty());
}
