use std::ops::RangeInclusive;

use super::general::quoted;
use super::markdown::{
    Section, item, on_one_line, paragraphs, phrase_starts, sections, with_code_masked,
    without_html_comments,
};
use super::prerequisites::{SENTENCE_MARKS, sentence_at};
use super::{Answer, Question, Reading};
use crate::intake::Assignment;

pub const HOUSE: &[Question] = &[
    Question {
        key: "wrong-implementation",
        asks: "Does a `Done when` item name a wrong implementation and what makes it fail?",
        read: wrong_implementation,
    },
    Question {
        key: "gate-named",
        asks: "Does the closing line name the gate command, `cargo xtask check`?",
        read: gate_named,
    },
    Question {
        key: "length",
        asks: "Is the body between 120 and 280 words?",
        read: length,
    },
    Question {
        key: "plain-title",
        asks: "Is the title free of an id prefix?",
        read: plain_title,
    },
];

const DONE_WHEN: &[&str] = &["done when"];
const WORDS: RangeInclusive<usize> = 120..=280;
const FAILS: &str = "fails";
const OPENERS: &[&str] = &["A", "An", "Any", "One"];
const RELATIVES: &[&str] = &["that", "which", "whose"];
const POINTS_AT_THE_ITEM: &[&str] = &["here", "that", "these", "this", "those"];
const WRONG_BY_NAME: &str = "A change ";
const TITLE_SEPARATORS: &[&str] = &[": ", " - ", " \u{2013} ", " \u{2014} "];

fn wrong_implementation(record: &Assignment) -> Reading {
    let body = without_html_comments(&record.body);
    let found = sections(&body, DONE_WHEN);
    let named: Vec<(Answer, String)> = found
        .iter()
        .flat_map(items)
        .flat_map(|item| failures_named(&item))
        .collect();
    for wanted in [Answer::Yes, Answer::Unknown] {
        let evidence: Vec<_> = named
            .iter()
            .filter(|(answer, _)| *answer == wanted)
            .map(|(_, sentence)| quoted(record, sentence.as_str()))
            .collect();
        if !evidence.is_empty() {
            return Reading {
                answer: wanted,
                evidence,
            };
        }
    }
    Reading {
        answer: Answer::No,
        evidence: found
            .iter()
            .flat_map(|section| std::iter::once(section.title.to_owned()).chain(items(section)))
            .map(|text| quoted(record, text))
            .collect(),
    }
}

fn items(section: &Section<'_>) -> Vec<String> {
    paragraphs(&section.text)
        .iter()
        .filter_map(|paragraph| item(paragraph))
        .filter(|words| !words.is_empty())
        .map(on_one_line)
        .collect()
}

fn failures_named(item: &str) -> Vec<(Answer, String)> {
    let prose = with_code_masked(item);
    phrase_starts(&prose, FAILS)
        .into_iter()
        .filter_map(|at| {
            let range = sentence_at(&prose, at);
            let sentence = item[range.clone()].trim();
            let says_more = sentence.len() < item.len();
            let before = prose[range.start..at].trim();
            let after = prose[at + FAILS.len()..range.end]
                .trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation() && c != '`');
            let answer = failure_named(before, after, says_more)?;
            Some((answer, sentence.trim_end_matches(SENTENCE_MARKS).to_owned()))
        })
        .collect()
}

fn failure_named(before: &str, after: &str, says_more: bool) -> Option<Answer> {
    let subject: Vec<&str> = before.split_whitespace().collect();
    let opens = subject.first().is_some_and(|word| OPENERS.contains(word));
    let fails_by_description = subject.last().is_some_and(|word| RELATIVES.contains(word));
    if !opens || fails_by_description {
        return None;
    }
    let points = after
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .is_some_and(|word| POINTS_AT_THE_ITEM.contains(&word));
    if points || before.starts_with(WRONG_BY_NAME) {
        (says_more || !after.is_empty()).then_some(Answer::Yes)
    } else {
        subject
            .iter()
            .any(|word| RELATIVES.contains(word))
            .then_some(Answer::Unknown)
    }
}

fn gate_named(record: &Assignment) -> Reading {
    let gate = crate::check().command.join(" ");
    let closing = paragraphs(&without_html_comments(&record.body))
        .pop()
        .map(|text| on_one_line(&text));
    let names_it = closing
        .as_ref()
        .is_some_and(|text| !phrase_starts(text, &gate).is_empty());
    Reading {
        answer: if names_it { Answer::Yes } else { Answer::No },
        evidence: closing
            .into_iter()
            .map(|text| quoted(record, text))
            .collect(),
    }
}

fn length(record: &Assignment) -> Reading {
    let words = without_html_comments(&record.body)
        .split_whitespace()
        .count();
    Reading {
        answer: if WORDS.contains(&words) {
            Answer::Yes
        } else {
            Answer::No
        },
        evidence: vec![quoted(record, format!("{words} words"))],
    }
}

fn plain_title(record: &Assignment) -> Reading {
    let title = record.title.trim();
    let answer = id_prefix(title);
    Reading {
        answer,
        evidence: if answer == Answer::Yes {
            Vec::new()
        } else {
            vec![quoted(record, title)]
        },
    }
}

fn id_prefix(title: &str) -> Answer {
    let first = title.split_whitespace().next().unwrap_or_default();
    let in_brackets = first.starts_with(['[', '(']) && first.ends_with([']', ')', ':']);
    let numbered_like_a_list = first.ends_with(['.', ')']);
    let cites_a_number = first
        .split('#')
        .skip(1)
        .any(|after| after.starts_with(|c: char| c.is_ascii_digit()));
    if cites_a_number || ((in_brackets || numbered_like_a_list) && is_id(first)) {
        return Answer::No;
    }
    let head = TITLE_SEPARATORS
        .iter()
        .filter_map(|separator| title.find(separator))
        .min()
        .map(|end| title[..end].split_whitespace().collect::<Vec<_>>());
    match head.as_deref() {
        Some([only]) if is_id(only) => Answer::No,
        Some([_, last]) if is_id(last) => Answer::Unknown,
        _ if is_id(first) && first.contains(|c: char| c.is_ascii_alphabetic()) => Answer::Unknown,
        _ => Answer::Yes,
    }
}

fn is_id(word: &str) -> bool {
    let word = word.trim_matches(['[', ']', '(', ')', ':', '.']);
    word.contains(|c: char| c.is_ascii_digit())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}
