#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    ANSWERS_HEARD, Clock, Cx, Mode, Outcome, OwnerQuestion, Programs, Said, Stop, Submitted,
};
use machines::unit::State;
use support::{Harness, SessionPlan, exited, prompt_of, starts_of};
use tracker::{
    AskedBy, NewQuestion, NewUnit, QuestionOption, QuestionRef, Settled, Tracker, UnitId,
};

fn asker(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match cx.session_until_settled(&workspace, &support::ask("Paint the shed."), 2)? {
        Said::Done { report, .. } => Ok(Outcome::Finished { note: report }),
        other => Ok(support::outcome_of(other).unwrap()),
    }
}

fn asks_and_stops(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &support::ask("Paint the shed."))?;
    Ok(support::outcome_of(said).unwrap())
}

fn finisher(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to do"),
    })
}

fn programs() -> Programs {
    Programs::new()
        .with("asker", asker)
        .with("asks-and-stops", asks_and_stops)
        .with("finisher", finisher)
}

fn add(harness: &Harness, title: &str, kind: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                kind,
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn work(harness: &Harness) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(&mut setup, &programs(), Mode::UntilEmpty).unwrap()
}

fn state(harness: &Harness, id: UnitId) -> State {
    Tracker::new(&mut harness.store()).show(id).unwrap().0.state
}

fn events(harness: &Harness) -> Vec<(i64, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn answer(harness: &Harness, id: i64, key: Option<&str>, note: &str) -> Settled {
    Tracker::new(&mut harness.store())
        .answer(
            &QuestionRef::Id(tracker::QuestionId(id)),
            key,
            note,
            harness.clock.now(),
        )
        .unwrap()
}

fn colour() -> OwnerQuestion {
    OwnerQuestion {
        question: String::from("Which colour?"),
        detail: String::from("The shed has no colour named."),
        options: vec![
            QuestionOption {
                key: String::from("green"),
                label: String::from("Green"),
                changes: String::from("the shed matches the door."),
            },
            QuestionOption {
                key: String::from("red"),
                label: String::from("Red"),
                changes: String::from("the shed stands out"),
            },
        ],
        default: Some(String::from("green")),
    }
}

fn asks(question: OwnerQuestion, then_writes: &str) -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from("primer.txt"), then_writes.to_owned())],
        asks: vec![question],
        submits: vec![(Submitted::Needs, String::from("Which colour?"))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    }
}

fn questions(harness: &Harness) -> i64 {
    harness
        .sql()
        .query_row("SELECT count(*) FROM question", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_session_asks_its_unit_waits_and_the_answer_reaches_the_next_session_in_the_same_tree() {
    let harness = Harness::new();
    let painter = add(&harness, "paint the shed", "asker");
    let other = add(&harness, "sweep the yard", "finisher");
    harness.plan(asks(colour(), "primed"));
    harness.plan(SessionPlan::writes("paint.txt", "green"));

    work(&harness);
    assert_eq!(state(&harness, painter), State::Waiting);
    assert_eq!(state(&harness, other), State::Done);
    assert_eq!(
        events(&harness),
        [
            (painter.0, String::from("claim")),
            (painter.0, String::from("suspend")),
            (other.0, String::from("claim")),
            (other.0, String::from("finish")),
        ],
        "the lane let go of the waiting unit and took the next"
    );
    let (question, _) = Tracker::new(&mut harness.store())
        .question(&QuestionRef::Id(tracker::QuestionId(1)))
        .unwrap();
    assert_eq!(question.title, "Which colour?");
    assert_eq!(question.default.as_deref(), Some("green"));
    assert_eq!(
        question.asked_by,
        Some(AskedBy {
            unit: painter,
            attempt: 1
        })
    );
    assert_eq!(
        questions(&harness),
        1,
        "the needs did not ask a second time"
    );

    answer(&harness, 1, Some("green"), "it should match the door");
    work(&harness);
    assert_eq!(state(&harness, painter), State::Done);
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    let first = prompt_of(&sessions[0]);
    let second = prompt_of(&sessions[1]);
    assert!(!first.contains(ANSWERS_HEARD), "{first}");
    assert!(second.starts_with("Paint the shed.\n\n---\n"), "{second}");
    assert!(
        second.contains(
            "- q:1 \"Which colour?\": the owner chose green (Green), which changes this: the shed matches the door. The owner's note: it should match the door"
        ),
        "{second}"
    );
    assert_eq!(sessions[0].dir, sessions[1].dir, "one work tree for both");
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:primer.txt", harness.branch(1))]
        ),
        "primed",
        "the second session started from the tree the first one left"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:paint.txt", harness.branch(1))]
        ),
        "green"
    );
}

#[test]
fn a_question_matching_an_open_one_is_not_asked_again_and_the_unit_waits_on_the_open_one() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add_question(
            &NewQuestion {
                title: "Which colour?",
                ..NewQuestion::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    let painter = add(&harness, "paint the shed", "asker");
    harness.plan(asks(
        OwnerQuestion {
            question: String::from("  which   colour "),
            ..OwnerQuestion::default()
        },
        "primed",
    ));
    harness.plan(SessionPlan::writes("paint.txt", "blue"));
    work(&harness);
    assert_eq!(state(&harness, painter), State::Waiting);
    assert_eq!(questions(&harness), 1);
    let asked: Vec<(i64, i64)> = harness
        .sql()
        .prepare("SELECT effect, question FROM asked")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, 1, "the session's needs is the open question");
    answer(&harness, 1, None, "blue");
    work(&harness);
    assert_eq!(state(&harness, painter), State::Done);
}

#[test]
fn a_program_that_does_not_wait_leaves_its_unit_stuck_and_the_answer_names_it_to_requeue() {
    let harness = Harness::new();
    let painter = add(&harness, "paint the shed", "asks-and-stops");
    harness.plan(SessionPlan::says(
        Submitted::Needs,
        "Which colour?\nNo colour is named.",
    ));
    work(&harness);
    assert_eq!(state(&harness, painter), State::Stuck);
    let (question, _) = Tracker::new(&mut harness.store())
        .question(&QuestionRef::Id(tracker::QuestionId(1)))
        .unwrap();
    assert_eq!(
        (question.title.as_str(), question.detail.as_str()),
        ("Which colour?", "No colour is named."),
        "a needs with no question asked files its report as one"
    );
    let settled = answer(&harness, 1, None, "green");
    let stuck: Vec<UnitId> = settled.stuck_askers.iter().map(|unit| unit.id).collect();
    assert_eq!(stuck, [painter]);
    assert!(settled.released.is_empty());
}

#[test]
fn a_session_that_keeps_asking_ends_with_its_needs_after_the_rounds_the_program_names() {
    let harness = Harness::new();
    let painter = add(&harness, "paint the shed", "asker");
    for round in 1..=3 {
        harness.plan(asks(
            OwnerQuestion {
                question: format!("Which colour, round {round}?"),
                ..OwnerQuestion::default()
            },
            "primed",
        ));
    }
    for id in 1..=2 {
        work(&harness);
        assert_eq!(state(&harness, painter), State::Waiting);
        answer(&harness, id, None, "green");
    }
    work(&harness);
    assert_eq!(
        state(&harness, painter),
        State::Stuck,
        "two rounds of waiting, then the third needs ends the program"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 3);
}
