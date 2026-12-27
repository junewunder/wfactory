#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Answer, AskedBy, Error, NewQuestion, NewUnit, On, QuestionId, QuestionOption, QuestionRef,
    Reply, Resolved, Tracker, UnitId, Wait,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn add(tracker: &mut Tracker<'_>, title: &str, needs: &[On]) -> UnitId {
    tracker
        .add_unit(
            &NewUnit {
                title,
                kind: "unit",
                needs,
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap()
}

fn claim(tracker: &mut Tracker<'_>) -> Result<UnitId, Wait> {
    tracker
        .claim("lane", TTL, at(1))
        .unwrap()
        .map(|claim| claim.unit.id)
}

fn option(key: &str, label: &str, changes: &str) -> QuestionOption {
    QuestionOption {
        key: key.to_owned(),
        label: label.to_owned(),
        changes: changes.to_owned(),
    }
}

fn keep_or_cut() -> Vec<QuestionOption> {
    vec![
        option("keep", "Keep the old API", "callers stay as they are"),
        option("cut", "Cut it", "every caller moves to the new API"),
    ]
}

fn named(name: &str) -> QuestionRef {
    QuestionRef::Name(name.to_owned())
}

fn refused<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn a_question_with_options_cannot_be_answered_without_one_of_its_keys() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let options = keep_or_cut();
    tracker
        .add_question(
            &NewQuestion {
                title: "Keep the old API?",
                name: Some("old-api"),
                options: &options,
                default: Some("keep"),
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    assert_eq!(
        refused(tracker.answer(&named("old-api"), None, "either", at(1))),
        "q:old-api \"Keep the old API?\" offers options: answer it with one of its keys: keep, cut"
    );
    assert_eq!(
        refused(tracker.answer(&named("old-api"), Some("maybe"), "hm", at(1))),
        "q:old-api \"Keep the old API?\" offers no option maybe: its keys are keep, cut"
    );
    assert_eq!(
        refused(tracker.answer(&named("old-api"), Some("cut"), "", at(1))),
        "answering a question needs a note saying why"
    );
    let settled = tracker
        .answer(&named("old-api"), Some("cut"), "nobody calls it", at(1))
        .unwrap();
    assert_eq!(
        settled.question.resolution_text().unwrap(),
        format!("answered cut (\"Cut it\") at {}: nobody calls it", at(1))
    );
}

#[test]
fn a_question_without_options_is_answered_with_a_note_alone() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let question = tracker
        .add_question(
            &NewQuestion {
                title: "The owner reviewed the API",
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    assert_eq!(question.reference(), QuestionRef::Id(QuestionId(1)));
    assert_eq!(
        refused(tracker.answer(&question.reference(), Some("yes"), "ok", at(1))),
        "q:1 \"The owner reviewed the API\" offers no options, so it is answered without a key, not yes"
    );
    tracker
        .answer(&QuestionRef::Id(QuestionId(1)), None, "read it", at(1))
        .unwrap();
}

#[test]
fn a_question_with_options_is_withdrawn_with_a_note_and_no_key() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let options = keep_or_cut();
    let unit = add(&mut tracker, "Move the callers", &[]);
    tracker
        .add_question(
            &NewQuestion {
                title: "Keep the old API?",
                name: Some("old-api"),
                options: &options,
                default: Some("keep"),
                blocks: &[unit],
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    assert_eq!(
        refused(tracker.withdraw(&named("old-api"), "", at(1))),
        "withdrawing a question needs a note saying why"
    );
    let settled = tracker
        .withdraw(&named("old-api"), "never mind", at(1))
        .unwrap();
    assert_eq!(
        settled.question.resolution_text().unwrap(),
        format!("withdrawn at {}: never mind", at(1))
    );
    assert_eq!(settled.released[0].id, unit);
}

#[test]
fn a_resolved_question_refuses_a_second_answer_and_quotes_the_first() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let options = keep_or_cut();
    tracker
        .add_question(
            &NewQuestion {
                title: "Keep the old API?",
                name: Some("old-api"),
                options: &options,
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    tracker
        .answer(&named("old-api"), Some("keep"), "two callers left", at(1))
        .unwrap();
    let first = format!(
        "q:old-api \"Keep the old API?\" was already answered keep (\"Keep the old API\") at {}: two callers left; a question is answered or withdrawn once and never changed after",
        at(1)
    );
    assert_eq!(
        refused(tracker.answer(&named("old-api"), Some("cut"), "changed my mind", at(2))),
        first
    );
    assert_eq!(
        refused(tracker.withdraw(&named("old-api"), "never mind", at(2))),
        first
    );
    tracker
        .add_question(
            &NewQuestion {
                title: "Ship on Friday?",
                name: Some("friday"),
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    tracker
        .withdraw(&named("friday"), "shipped already", at(3))
        .unwrap();
    assert_eq!(
        refused(tracker.answer(&named("friday"), None, "yes", at(4))),
        format!(
            "q:friday \"Ship on Friday?\" was already withdrawn at {}: shipped already; a question is answered or withdrawn once and never changed after",
            at(3)
        )
    );
}

#[test]
fn a_unit_needing_an_open_question_is_skipped_by_claim_and_taken_once_it_is_resolved_either_way() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let options = keep_or_cut();
    let waits_for_answer = add(&mut tracker, "Move the callers", &[]);
    let waits_for_withdrawal = add(&mut tracker, "Ship it", &[]);
    let free = add(&mut tracker, "Rename the module", &[]);
    tracker
        .add_question(
            &NewQuestion {
                title: "Keep the old API?",
                name: Some("old-api"),
                options: &options,
                blocks: &[waits_for_answer],
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    tracker
        .add_question(
            &NewQuestion {
                title: "Ship on Friday?",
                blocks: &[waits_for_withdrawal],
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    assert_eq!(claim(&mut tracker), Ok(free));
    let Err(Wait::Blocked { open_questions, .. }) = claim(&mut tracker) else {
        panic!("both units wait on their questions");
    };
    assert_eq!(
        open_questions
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        vec![
            "\"Keep the old API?\" (q:old-api)",
            "\"Ship on Friday?\" (q:2)"
        ]
    );
    let listed: Vec<_> = tracker
        .questions()
        .unwrap()
        .into_iter()
        .map(|question| (question.reference().to_string(), question.waiting))
        .collect();
    assert_eq!(
        listed,
        vec![(String::from("q:old-api"), 1), (String::from("q:2"), 1)]
    );
    let withdrawn = tracker
        .withdraw(&QuestionRef::Id(QuestionId(2)), "not this week", at(2))
        .unwrap();
    assert_eq!(withdrawn.released[0].id, waits_for_withdrawal);
    assert_eq!(claim(&mut tracker), Ok(waits_for_withdrawal));
    let listed: Vec<_> = tracker
        .questions()
        .unwrap()
        .into_iter()
        .map(|question| question.reference().to_string())
        .collect();
    assert_eq!(listed, vec!["q:old-api", "q:2"], "open questions first");
    tracker
        .answer(&named("old-api"), Some("cut"), "nobody calls it", at(3))
        .unwrap();
    assert_eq!(claim(&mut tracker), Ok(waits_for_answer));
}

#[test]
fn a_unit_hears_each_resolved_question_it_needs_with_the_chosen_option() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let options = keep_or_cut();
    let unit = add(&mut tracker, "Move the callers", &[]);
    for (name, title) in [
        ("old-api", "Keep the old API?"),
        ("friday", "Ship on Friday?"),
    ] {
        tracker
            .add_question(
                &NewQuestion {
                    title,
                    name: Some(name),
                    options: if name == "old-api" { &options } else { &[] },
                    blocks: &[unit],
                    asked_by: (name == "friday").then_some(AskedBy { unit, attempt: 1 }),
                    ..NewQuestion::default()
                },
                at(0),
            )
            .unwrap();
    }
    assert_eq!(tracker.answers(unit).unwrap(), Vec::<Answer>::new());
    tracker
        .answer(&named("old-api"), Some("cut"), "nobody calls it", at(1))
        .unwrap();
    tracker
        .withdraw(&named("friday"), "not this week", at(1))
        .unwrap();
    assert_eq!(
        tracker.answers(unit).unwrap(),
        vec![
            Answer {
                question: QuestionId(1),
                title: String::from("Keep the old API?"),
                reply: Reply::Answered {
                    github: None,
                    option: Some(option("cut", "Cut it", "every caller moves to the new API")),
                    note: String::from("nobody calls it"),
                },
            },
            Answer {
                question: QuestionId(2),
                title: String::from("Ship on Friday?"),
                reply: Reply::Withdrawn {
                    note: String::from("not this week"),
                },
            },
        ]
    );
    let (question, needing) = tracker.question(&named("friday")).unwrap();
    assert_eq!(question.asked_by, Some(AskedBy { unit, attempt: 1 }));
    assert_eq!(
        question.resolution.map(|resolution| resolution.resolved()),
        Some(Resolved::Withdrawn)
    );
    assert_eq!(needing[0].id, unit);
}

#[test]
fn a_new_question_is_refused_by_name_when_its_options_or_name_are_malformed() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let ask = |tracker: &mut Tracker<'_>, new: NewQuestion<'_>| {
        tracker
            .add_question(&new, at(0))
            .map(|question| question.id)
    };
    let one = [option("keep", "Keep", "nothing")];
    let twice = [
        option("keep", "Keep", "nothing"),
        option("keep", "Keep", "x"),
    ];
    let bad_key = [option("Keep", "Keep", "nothing"), option("cut", "Cut", "x")];
    let options = keep_or_cut();
    for (new, expected) in [
        (
            NewQuestion {
                title: "q",
                options: &one,
                ..NewQuestion::default()
            },
            "a question offers two or more options or none: the one option keep leaves nothing to choose",
        ),
        (
            NewQuestion {
                title: "q",
                options: &twice,
                ..NewQuestion::default()
            },
            "the question offers option keep twice: each option has a key of its own",
        ),
        (
            NewQuestion {
                title: "q",
                options: &bad_key,
                ..NewQuestion::default()
            },
            "\"Keep\" is not an option key: an option's key is lowercase letters, digits and dashes, starting with a letter or digit, such as keep",
        ),
        (
            NewQuestion {
                title: "q",
                options: &options,
                default: Some("maybe"),
                ..NewQuestion::default()
            },
            "the default maybe is not one of the question's options: cut, keep",
        ),
        (
            NewQuestion {
                title: "q",
                default: Some("keep"),
                ..NewQuestion::default()
            },
            "the default keep needs options to choose from: add them with --option",
        ),
        (
            NewQuestion {
                title: "q",
                name: Some("42"),
                ..NewQuestion::default()
            },
            "\"42\" is not a question name: a question's name is lowercase letters, digits and dashes with at least one letter, starting with a letter or digit, such as api-review",
        ),
        (
            NewQuestion {
                title: "",
                ..NewQuestion::default()
            },
            "a question needs a title that is not empty",
        ),
        (
            NewQuestion {
                title: "q",
                blocks: &[UnitId(9)],
                ..NewQuestion::default()
            },
            "unit 9: no such unit",
        ),
    ] {
        assert_eq!(refused(ask(&mut tracker, new)), expected);
    }
    assert_eq!(
        tracker.questions().unwrap(),
        Vec::new(),
        "nothing refused was added"
    );
    ask(
        &mut tracker,
        NewQuestion {
            title: "q",
            name: Some("go"),
            ..NewQuestion::default()
        },
    )
    .unwrap();
    assert_eq!(
        refused(ask(
            &mut tracker,
            NewQuestion {
                title: "again",
                name: Some("go"),
                ..NewQuestion::default()
            }
        )),
        "a question named go already exists: `tracker question show go` shows it"
    );
    assert_eq!(
        "keep=Keep it::callers stay".parse::<QuestionOption>(),
        Ok(option("keep", "Keep it", "callers stay"))
    );
    assert!(
        "keep=Keep it"
            .parse::<QuestionOption>()
            .unwrap_err()
            .contains("has no '::'")
    );
}
