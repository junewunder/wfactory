#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Program, Programs, Stop, Wait};
use machines::unit::State;
use support::{CRASH, Harness, exited, quiet_crashes};
use tracker::{Edited, NewQuestion, NewText, On, QuestionRef, Tracker, UnitId};

const OLD: &str = "Fold it once.";
const NEW: &str = "Fold it twice.";
const FOLD: &str = "fold";
const WHICH_WAY: &str = "which-way";

fn fold(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<(), Stop> {
    let workspace = cx.workspace()?;
    cx.run(
        &workspace,
        lane::Run {
            name: String::from(FOLD),
            command: vec![String::from(FOLD), unit.body.clone()],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    Ok(())
}

fn dies_once_it_has_folded(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    fold(cx, unit)?;
    std::panic::panic_any(CRASH)
}

fn folds_as_the_body_says(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    fold(cx, unit)?;
    let which_way = On::Question(QuestionRef::Name(String::from(WHICH_WAY)));
    cx.wait_on(Wait::on(vec![which_way]))?;
    Ok(Outcome::Finished {
        note: unit.body.clone(),
    })
}

fn work(harness: &Harness) -> Vec<lane::Settled> {
    work_with(harness, folds_as_the_body_says)
}

fn work_with(harness: &Harness, program: Program) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let programs = Programs::new().with("unit", program);
    lane::work(&mut setup, &programs, Mode::Once).unwrap()
}

fn edit(harness: &Harness, id: UnitId) -> Result<Edited, tracker::Error> {
    let new = NewText {
        title: None,
        body: Some(NEW),
    };
    Tracker::new(&mut harness.store()).edit(id, &new, "miscounted", harness.clock.now())
}

fn assert_refused(edited: Result<Edited, tracker::Error>, state: State) {
    let refused = edited.unwrap_err();
    assert!(
        matches!(refused, tracker::Error::TextInUse { state: found, .. } if found == state),
        "{refused}"
    );
}

fn world() -> (Harness, UnitId) {
    let harness = Harness::new();
    for body in [OLD, NEW] {
        harness.check_ends(&format!("{FOLD} {body}"), vec![exited(0)]);
    }
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("Fold the map", OLD, "unit", now).unwrap();
    let question = NewQuestion {
        title: "Which way?",
        name: Some(WHICH_WAY),
        ..NewQuestion::default()
    };
    tracker.add_question(&question, now).unwrap();
    (harness, id)
}

fn answer(harness: &Harness) {
    let question = QuestionRef::Name(String::from(WHICH_WAY));
    Tracker::new(&mut harness.store())
        .answer(&question, None, "east", harness.clock.now())
        .unwrap();
}

fn ended_on(settled: &[lane::Settled]) -> &str {
    let [settled] = settled else {
        panic!("{settled:?}");
    };
    match &settled.ended {
        Ok(Outcome::Finished { note }) => note,
        ended => panic!("{ended:?}"),
    }
}

#[test]
fn an_attempt_that_is_replayed_after_a_crash_or_a_wait_has_the_text_it_began_with() {
    quiet_crashes();
    let (harness, id) = world();
    let died = catch_unwind(AssertUnwindSafe(|| {
        work_with(&harness, dies_once_it_has_folded)
    }));
    assert_eq!(died.unwrap_err().downcast_ref(), Some(&CRASH));
    let while_claimed = edit(&harness, id);
    let suspended = work(&harness);
    assert!(
        matches!(suspended[0].ended, Err(Stop::Suspended { .. })),
        "{suspended:?}"
    );
    let while_waiting = edit(&harness, id);
    answer(&harness);
    assert_eq!(ended_on(&work(&harness)), OLD);
    assert_refused(while_claimed, State::Claimed);
    assert_refused(while_waiting, State::Waiting);
}

#[test]
fn a_lane_that_claims_a_unit_after_its_edit_works_from_the_new_body() {
    let (harness, id) = world();
    answer(&harness);
    let now = harness.clock.now();
    Tracker::new(&mut harness.store())
        .park(id, "", now)
        .unwrap();
    edit(&harness, id).unwrap();
    Tracker::new(&mut harness.store())
        .unpark(id, "", now)
        .unwrap();
    assert_eq!(ended_on(&work(&harness)), NEW);
}
