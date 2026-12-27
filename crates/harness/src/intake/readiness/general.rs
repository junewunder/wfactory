use super::markdown::{on_one_line, paragraphs, sections, without_html_comments};
use super::phrases::{PHRASES, says_any};
use super::places::place;
use super::prerequisites::prerequisites;
use super::reserved::unanswered_choice;
use super::{Answer, AskedOf, Question, Quote, Reading};
use crate::intake::Assignment;

pub const GENERAL: &[Question] = &[
    Question {
        key: "acceptance",
        asks: "Does the body have an acceptance section with an item someone can observe?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: acceptance,
    },
    Question {
        key: "place",
        asks: "Does the body name where, as a path or symbol in code formatting?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: place,
    },
    Question {
        key: "prerequisites",
        asks: "Is every prerequisite stated in the body or a comment also a native blocker?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: prerequisites,
    },
    Question {
        key: "one-change",
        asks: "Is it one change?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: one_change,
    },
    Question {
        key: "unanswered-choice",
        asks: "Does the issue mark a choice for the project that nobody has answered?",
        ready: Answer::No,
        asked_of: AskedOf::EveryIssue,
        read: unanswered_choice,
    },
];

pub fn quoted(record: &Assignment, text: impl Into<String>) -> Quote {
    Quote {
        url: record.url.clone(),
        text: text.into(),
    }
}

fn acceptance(record: &Assignment) -> Reading {
    let body = without_html_comments(&record.body);
    let found = sections(&body, PHRASES.acceptance_titles);
    let items: Vec<Quote> = found
        .iter()
        .flat_map(|section| &section.items)
        .map(|item| quoted(record, *item))
        .collect();
    if items.is_empty() {
        Reading {
            answer: Answer::No,
            evidence: found
                .iter()
                .map(|section| quoted(record, section.title))
                .collect(),
        }
    } else {
        Reading {
            answer: Answer::Yes,
            evidence: items,
        }
    }
}

fn one_change(record: &Assignment) -> Reading {
    let open = record
        .sub_issues
        .nodes
        .iter()
        .filter(|issue| issue.state.eq_ignore_ascii_case("open"))
        .map(|issue| Quote {
            url: issue.url.clone(),
            text: issue.title.clone(),
        });
    let body = without_html_comments(&record.body);
    let tracking = std::iter::once(record.title.clone())
        .chain(paragraphs(&body).into_iter().map(|text| on_one_line(&text)))
        .filter(|text| says_any(text, PHRASES.tracking))
        .map(|text| quoted(record, text));
    let evidence: Vec<Quote> = open.chain(tracking).collect();
    Reading {
        answer: if evidence.is_empty() {
            Answer::Unknown
        } else {
            Answer::No
        },
        evidence,
    }
}
