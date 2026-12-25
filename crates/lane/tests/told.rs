#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lane::{Clock, Cx, Mode, Outcome, Programs, Said, Stop};
use machines::told_message::State;
use os::{JobSpec, Observed, StartError};
use support::{
    Harness, LIMIT_TEXT_ONLY, SessionPlan, ask, ended_by_the_limit, exited, prompt_of, starts_of,
};
use tracker::{Acting, GivenIn, ToldMessage, ToldMessages, Tracker, Unit, UnitId};

const TEXT: &str = "leave the printer alone";

fn add(harness: &Harness) -> UnitId {
    Tracker::new(&mut harness.store())
        .add("greet", "", "unit", harness.clock.now())
        .unwrap()
}

fn until_done(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    for _ in 0..4 {
        match cx.session(&workspace, &ask(&unit.title))? {
            Said::Done { report, .. } if report.contains("last") => {
                return Ok(Outcome::Finished { note: report });
            }
            _ => {}
        }
    }
    Ok(Outcome::Cant {
        why: String::from("no session was the last"),
    })
}

fn told_at_the_first_sleep(harness: &Harness, unit: UnitId) {
    let (db, clock) = (harness.db.clone(), harness.clock.clone());
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            let id = uuid::Uuid::from_u128(support::STORE_ID);
            let mut store = store::Store::open(&db, id).unwrap();
            ToldMessages::new(&mut store)
                .tell(unit, TEXT, &Acting::default(), clock.now())
                .unwrap();
        }
    });
}

fn running_then(last: Observed, plan: SessionPlan) -> SessionPlan {
    let running = Observed::Running {
        pid: 5,
        memory_in_use: None,
    };
    SessionPlan {
        then: vec![running, last],
        ..plan
    }
}

fn work(harness: &Harness) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let programs = Programs::new().with("unit", until_done);
    for _ in 0..1000 {
        lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
        if lane::nothing_on_its_way(setup.store, setup.clock.now()).unwrap() {
            return;
        }
    }
    panic!("the queue never emptied");
}

fn prompts_with_the_text(harness: &Harness) -> Vec<bool> {
    starts_of(harness, "claude")
        .iter()
        .map(|session| prompt_of(session).contains(TEXT))
        .collect()
}

fn told(harness: &Harness, unit: UnitId) -> ToldMessage {
    tracker::told_messages(&harness.sql(), unit)
        .unwrap()
        .remove(0)
}

#[test]
fn a_session_that_never_calls_again_leaves_the_message_to_the_next_ones_prompt() {
    let harness = Harness::new();
    let unit = add(&harness);
    harness.plan(running_then(exited(0), SessionPlan::ends(Vec::new())));
    harness.plan(SessionPlan::done("not yet"));
    harness.plan(SessionPlan::done("the last"));
    told_at_the_first_sleep(&harness, unit);
    work(&harness);
    assert_eq!(prompts_with_the_text(&harness), [false, true, false]);
    let kept = told(&harness, unit);
    assert_eq!(kept.state, State::Given);
    let given = kept.given.unwrap();
    assert!(
        matches!(given.given_in, GivenIn::PromptOfJob(_)),
        "{given:?}"
    );
}

#[test]
fn a_session_that_submitted_as_the_message_came_leaves_it_to_the_next_ones_prompt() {
    let harness = Harness::new();
    let unit = add(&harness);
    harness.plan(running_then(exited(0), SessionPlan::done("not yet")));
    harness.plan(SessionPlan::done("the last"));
    told_at_the_first_sleep(&harness, unit);
    work(&harness);
    assert_eq!(prompts_with_the_text(&harness), [false, true]);
}

#[test]
fn a_session_its_provider_never_served_leaves_the_message_in_the_prompt_after_it() {
    let harness = Harness::new();
    let unit = add(&harness);
    harness.plan(running_then(exited(0), SessionPlan::ends(Vec::new())));
    harness.plan(ended_by_the_limit("", LIMIT_TEXT_ONLY));
    harness.plan(SessionPlan::done("the last"));
    told_at_the_first_sleep(&harness, unit);
    work(&harness);
    assert_eq!(prompts_with_the_text(&harness), [false, true, true]);
    assert_eq!(told(&harness, unit).given.unwrap().attempt, 2);
}

#[test]
fn a_session_whose_start_is_refused_or_never_asked_for_leaves_the_message_in_the_prompt_after_it() {
    let refused = |spec: &JobSpec| StartError::Refused {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: String::from("no such slice"),
    };
    let not_asked = |spec: &JobSpec| StartError::NotAsked {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: String::from("cannot run systemd-run"),
    };
    let errors: [fn(&JobSpec) -> StartError; 2] = [refused, not_asked];
    for error in errors {
        let harness = Harness::new();
        let unit = add(&harness);
        harness.plan(running_then(exited(0), SessionPlan::ends(Vec::new())));
        harness.plan(SessionPlan::done("the last"));
        told_at_the_first_sleep(&harness, unit);
        let sessions = AtomicUsize::new(0);
        harness.os.refuse_start(move |spec| {
            let is_a_session = spec.command.first().is_some_and(|name| name == "claude");
            (is_a_session && sessions.fetch_add(1, Ordering::SeqCst) == 1).then(|| error(spec))
        });
        work(&harness);
        assert_eq!(prompts_with_the_text(&harness), [false, true, true]);
        assert_eq!(told(&harness, unit).state, State::Given);
    }
}
