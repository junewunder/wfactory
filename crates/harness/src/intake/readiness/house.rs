use std::ops::RangeInclusive;

use super::general::quoted;
use super::markdown::{
    Section, item, on_one_line, paragraphs, phrase_starts, sections, with_code_masked,
    without_html_comments,
};
use super::prerequisites::{SENTENCE_MARKS, sentence_at};
use super::{Answer, AskedOf, Question, Reading};
use crate::intake::Assignment;

pub const HOUSE: &[Question] = &[
    Question {
        key: "wrong-implementation",
        asks: "Does a `Done when` item name a wrong implementation and what makes it fail?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: wrong_implementation,
    },
    Question {
        key: "gate-named",
        asks: "Does the closing line name the gate command, `cargo xtask check`?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: gate_named,
    },
    Question {
        key: "length",
        asks: "Is the body between 120 and 280 words?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: length,
    },
    Question {
        key: "plain-title",
        asks: "Is the title free of an id prefix?",
        ready: Answer::Yes,
        asked_of: AskedOf::EveryIssue,
        read: plain_title,
    },
];

const DONE_WHEN: &[&str] = &["done when"];
const WORDS: RangeInclusive<usize> = 120..=280;
const FAILS: &str = "fails";
const FAIL: &str = "fail";
const OPENERS: &[&str] = &["A", "An", "Any", "One"];
const RELATIVES: &[&str] = &["that", "which", "whose"];
const POINTS_AT_THE_ITEM: &[&str] = &["here", "that", "these", "this", "those"];
const LEADS_TO_WHAT_CATCHES_IT: &[&str] =
    &["against", "at", "both", "each", "every", "its", "on", "the"];
const ITEM_NAMES: &[&str] = &["bullet", "bullets", "item", "items"];
const CHECK_NAMES: &[&str] = &[
    "assertion",
    "assertions",
    "check",
    "checks",
    "test",
    "tests",
];
const WORDS_TO_WHAT_CATCHES_IT: usize = 4;
const CLAUSE_MARKS: &[char] = &[',', ';', ':', '.', '!', '?'];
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
    let mut named = Vec::new();
    let mut at = 0;
    while at < prose.len() {
        let range = sentence_at(&prose, at);
        at = range.end;
        let sentence = item[range.clone()].trim();
        let says_more = sentence.len() < item.len();
        if let Some(answer) = failure_named(prose[range].trim(), says_more) {
            let quote = sentence.trim_end_matches(SENTENCE_MARKS).to_owned();
            named.push((answer, quote));
        }
    }
    named
}

fn failure_named(sentence: &str, says_more: bool) -> Option<Answer> {
    let opens = words(sentence)
        .next()
        .is_some_and(|word| OPENERS.contains(&word));
    let failures: Vec<(&str, &str)> = phrase_starts(sentence, FAILS)
        .into_iter()
        .map(|at| (&sentence[..at], &sentence[at + FAILS.len()..]))
        .collect();
    let names_a_wrong_one = |(before, after): &(&str, &str)| {
        let by_description = words(before)
            .last()
            .is_some_and(|word| RELATIVES.contains(&word));
        let known = before.starts_with(WRONG_BY_NAME) || caught_by(after) == Some(Answer::Yes);
        opens && !by_description && known
    };
    let wrong: Vec<_> = failures.iter().filter(|f| names_a_wrong_one(f)).collect();
    if !wrong.is_empty() {
        let has_a_cause = says_more || wrong.iter().any(|(_, after)| !is_blank(after));
        return has_a_cause.then_some(Answer::Yes);
    }
    let is_caught = failures.iter().any(|(_, after)| caught_by(after).is_some())
        || phrase_starts(sentence, FAIL)
            .into_iter()
            .any(|at| caught_by(&sentence[at + FAIL.len()..]).is_some());
    let may_be_wrong = opens
        && (words(sentence).any(|word| RELATIVES.contains(&word))
            || failures.iter().any(|(_, after)| gives_a_reason(after))
            || ends_a_clause_at_the_item(sentence));
    (is_caught || may_be_wrong).then_some(Answer::Unknown)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn is_blank(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_whitespace() || c.is_ascii_punctuation() && c != '`')
}

fn caught_by(after: &str) -> Option<Answer> {
    let clause = after.split(CLAUSE_MARKS).next().unwrap_or_default();
    let named: Vec<&str> = words(clause).take(WORDS_TO_WHAT_CATCHES_IT).collect();
    let first = named.first()?;
    let names = |nouns: &[&str]| {
        nouns.contains(first)
            || LEADS_TO_WHAT_CATCHES_IT.contains(first)
                && named.iter().any(|word| nouns.contains(word))
    };
    if POINTS_AT_THE_ITEM.contains(first) || names(ITEM_NAMES) {
        Some(Answer::Yes)
    } else {
        names(CHECK_NAMES).then_some(Answer::Unknown)
    }
}

fn gives_a_reason(after: &str) -> bool {
    !is_blank(after) && (after.starts_with(CLAUSE_MARKS) || words(after).next() == Some("because"))
}

fn ends_a_clause_at_the_item(sentence: &str) -> bool {
    sentence.split(CLAUSE_MARKS).any(|clause| {
        words(clause)
            .last()
            .is_some_and(|word| POINTS_AT_THE_ITEM.contains(&word))
    })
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
