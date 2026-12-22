use wf::json;

use super::{NONE_LISTED, Report, Reviewed, Unread, named};
use crate::intake::readiness::{Answer, Answered, Quote, Reading, Review};

fn url(number: u64) -> String {
    format!("https://github.test/o/r/issues/{number}")
}

fn quote(url: String, text: &str) -> Quote {
    Quote {
        url,
        text: text.to_owned(),
    }
}

fn answered(asks: &'static str, ready: Answer, answer: Answer, evidence: Vec<Quote>) -> Answered {
    Answered {
        key: "greets",
        asks,
        ready,
        reading: Reading { answer, evidence },
    }
}

fn reviewed(title: &str, number: u64, answered: Vec<Answered>) -> Reviewed {
    Reviewed {
        name: named(title, number),
        url: url(number),
        review: Review { answered },
    }
}

fn answering(title: &str, number: u64, ready: Answer, answers: &[Answer]) -> Reviewed {
    let answered = answers
        .iter()
        .map(|answer| answered("Does it greet?", ready, *answer, Vec::new()))
        .collect();
    reviewed(title, number, answered)
}

fn greeting() -> Report {
    let comment = format!("{}#issuecomment-1", url(42));
    Report {
        reviewed: vec![reviewed(
            "Say hello",
            42,
            vec![
                answered(
                    "Does it greet?",
                    Answer::Yes,
                    Answer::Yes,
                    vec![quote(url(42), "It\ngreets."), quote(comment, "Hello.")],
                ),
                answered("Is it short?", Answer::Yes, Answer::Unknown, Vec::new()),
            ],
        )],
        unread: vec![Unread {
            name: named("Wave", 43),
            why: String::from("it is gone"),
        }],
    }
}

#[test]
fn each_issue_is_named_by_its_title_with_one_line_for_each_question() {
    assert_eq!(
        greeting().human(),
        r#"Say hello (#42)
  yes: Does it greet? "It greets."; "Hello." in https://github.test/o/r/issues/42#issuecomment-1
  unknown: Is it short?

Wave (#43)
  cannot be read: it is gone"#
    );
    assert_eq!(Report::default().human(), NONE_LISTED);
}

#[test]
fn the_json_names_each_issue_by_its_title_too() {
    assert_eq!(
        greeting().json(),
        json!({
            "issues": [{
                "issue": "Say hello (#42)",
                "url": url(42),
                "questions": [
                    {
                        "key": "greets",
                        "question": "Does it greet?",
                        "answer": "yes",
                        "ready_answer": "yes",
                        "evidence": [
                            {"text": "It\ngreets.", "url": url(42)},
                            {"text": "Hello.", "url": format!("{}#issuecomment-1", url(42))},
                        ],
                    },
                    {
                        "key": "greets",
                        "question": "Is it short?",
                        "answer": "unknown",
                        "ready_answer": "yes",
                        "evidence": [],
                    },
                ],
            }],
            "unread": [{"issue": "Wave (#43)", "why": "it is gone"}],
        })
    );
}

fn order(reviewed: Vec<Reviewed>) -> Vec<String> {
    let mut report = Report {
        reviewed,
        unread: Vec::new(),
    };
    report.falling_short_first();
    report.reviewed.into_iter().map(|it| it.name).collect()
}

#[test]
fn an_issue_with_a_no_comes_first_and_one_with_only_yes_last() {
    use Answer::{No, Unknown, Yes};
    let listed = vec![
        answering("Only yes", 1, Yes, &[Yes, Yes]),
        answering("An unknown", 2, Yes, &[Yes, Unknown]),
        answering("A no", 3, Yes, &[Unknown, No]),
    ];
    assert_eq!(
        order(listed),
        ["A no (#3)", "An unknown (#2)", "Only yes (#1)"]
    );
}

#[test]
fn a_question_a_ready_issue_answers_no_puts_the_yes_first() {
    let listed = vec![
        answering("No choice is open", 1, Answer::No, &[Answer::No]),
        answering("A choice is open", 2, Answer::No, &[Answer::Yes]),
    ];
    assert_eq!(
        order(listed),
        ["A choice is open (#2)", "No choice is open (#1)"]
    );
}
