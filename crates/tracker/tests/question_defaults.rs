#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Barrier;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use store::Store;
use tracker::{
    Error, FACTORY_ACTOR, NewQuestion, NewUnit, On, Question, QuestionOption, QuestionRef, Reply,
    Resolution, Tracker, UnitId,
};
use uuid::Uuid;

const HOUR: SignedDuration = SignedDuration::from_hours(1);
const BY_SILENCE: &str = "the factory chose it because nobody answered within 2h";

fn at(hours: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + hours * 3600).unwrap()
}

fn open(dir: &Path) -> Store {
    Store::open(&dir.join("state.db"), Uuid::from_u128(1)).unwrap()
}

fn options() -> Vec<QuestionOption> {
    ["green", "red"]
        .map(|key| QuestionOption {
            key: key.to_owned(),
            label: key.to_uppercase(),
            changes: format!("the shed is {key}"),
        })
        .to_vec()
}

fn ask(tracker: &mut Tracker<'_>, title: &str, after: Option<SignedDuration>) -> Question {
    tracker
        .add_question(
            &NewQuestion {
                title,
                options: &options(),
                default: Some("green"),
                default_after: after,
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap()
}

fn resolution(tracker: &Tracker<'_>, asked: &Question) -> Option<Resolution> {
    tracker.question(&asked.reference()).unwrap().0.resolution
}

#[test]
fn a_question_takes_its_default_once_its_time_is_counted_and_never_reads_as_a_persons_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let mut tracker = Tracker::new(&mut store);
    let timed = ask(&mut tracker, "Which colour?", Some(HOUR * 2));
    let patient = ask(&mut tracker, "Which roof?", None);
    let painter: UnitId = tracker
        .add_unit(
            &NewUnit {
                title: "paint the shed",
                kind: "unit",
                needs: &[On::Question(timed.reference())],
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap();

    assert!(
        tracker
            .count_towards_defaults(HOUR, at(1))
            .unwrap()
            .is_empty()
    );
    assert_eq!(tracker.time_left_before_a_default().unwrap(), Some(HOUR));
    let taken = tracker.count_towards_defaults(HOUR, at(2)).unwrap();

    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].released[0].id, painter);
    assert_eq!(
        resolution(&tracker, &timed),
        Some(Resolution::Defaulted {
            at: at(2),
            chosen: String::from("green"),
            note: String::from(BY_SILENCE),
        })
    );
    assert_eq!(resolution(&tracker, &patient), None);
    assert!(
        matches!(&tracker.answers(painter).unwrap()[..], [answer] if matches!(&answer.reply, Reply::Defaulted { option: Some(option), .. } if option.key == "green"))
    );
    let late = tracker
        .answer(&timed.reference(), Some("red"), "red, please", at(3))
        .unwrap_err();
    assert!(
        late.to_string().contains(&format!(
            "already defaulted to green (\"GREEN\") at {}: {BY_SILENCE}",
            at(2)
        )),
        "{late}"
    );
    drop(tracker);
    let moves = store
        .transitions(machines::question::State::NAME, timed.id.0)
        .unwrap();
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].actor, FACTORY_ACTOR);
}

#[test]
fn only_time_since_a_question_was_asked_counts_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let mut tracker = Tracker::new(&mut store);
    let asked = ask(&mut tracker, "Which colour?", Some(HOUR * 2));
    assert!(
        tracker
            .count_towards_defaults(HOUR * 9, at(1))
            .unwrap()
            .is_empty()
    );
    assert_eq!(tracker.time_left_before_a_default().unwrap(), Some(HOUR));
    assert_eq!(resolution(&tracker, &asked), None);
}

#[test]
fn a_time_needs_a_default_to_take_and_some_length() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let mut tracker = Tracker::new(&mut store);
    let without_a_default = NewQuestion {
        title: "Which colour?",
        options: &options(),
        default_after: Some(HOUR),
        ..NewQuestion::default()
    };
    assert!(matches!(
        tracker.add_question(&without_a_default, at(0)),
        Err(Error::DefaultAfterWithoutDefault)
    ));
    let at_once = NewQuestion {
        default: Some("green"),
        default_after: Some(SignedDuration::ZERO),
        ..without_a_default
    };
    assert!(matches!(
        tracker.add_question(&at_once, at(0)),
        Err(Error::DefaultAfterNoTime(_))
    ));
}

#[test]
fn the_factorys_setting_makes_a_time_longer_or_takes_it_off_and_never_shorter() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let mut tracker = Tracker::new(&mut store);
    let short = ask(&mut tracker, "Which colour?", Some(HOUR));
    let long = ask(&mut tracker, "Which roof?", Some(HOUR * 9));
    let after = |tracker: &Tracker<'_>, asked: &Question| {
        let (question, _) = tracker.question(&asked.reference()).unwrap();
        question.takes_default.map(|takes| takes.after)
    };
    tracker.hold_defaults_to(Some(HOUR * 4)).unwrap();
    assert_eq!(after(&tracker, &short), Some(HOUR * 4));
    assert_eq!(after(&tracker, &long), Some(HOUR * 9));
    tracker.hold_defaults_to(None).unwrap();
    assert_eq!(after(&tracker, &short), None);
    assert!(
        tracker
            .count_towards_defaults(HOUR * 99, at(99))
            .unwrap()
            .is_empty()
    );
    assert_eq!(resolution(&tracker, &long), None);
}

#[test]
fn an_answer_at_the_moment_the_time_is_over_wins_or_loses_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let asked: Vec<QuestionRef> = (0..20)
        .map(|n| {
            let mut tracker = Tracker::new(&mut store);
            ask(
                &mut tracker,
                &format!("Which colour for shed {n}?"),
                Some(HOUR),
            )
            .reference()
        })
        .collect();
    let together = Barrier::new(2);
    let answered: Vec<bool> = std::thread::scope(|scope| {
        let person = scope.spawn(|| {
            let mut store = open(dir.path());
            let mut tracker = Tracker::new(&mut store);
            together.wait();
            asked
                .iter()
                .map(
                    |question| match tracker.answer(question, Some("red"), "red, please", at(1)) {
                        Ok(_) => true,
                        Err(Error::AlreadyResolved { .. }) => false,
                        Err(other) => panic!("{other}"),
                    },
                )
                .collect()
        });
        let mut store = open(dir.path());
        together.wait();
        Tracker::new(&mut store)
            .count_towards_defaults(HOUR, at(1))
            .unwrap();
        person.join().unwrap()
    });
    let tracker = Tracker::new(&mut store);
    for (question, by_a_person) in asked.iter().zip(answered) {
        let whole = match tracker.question(question).unwrap().0.resolution.unwrap() {
            Resolution::Answered { chosen, note, .. } => {
                by_a_person && chosen.as_deref() == Some("red") && note == "red, please"
            }
            Resolution::Defaulted { chosen, note, .. } => {
                !by_a_person && chosen == "green" && note.contains("nobody answered")
            }
            Resolution::Withdrawn { .. } => false,
        };
        assert!(whole, "{question}");
    }
}
