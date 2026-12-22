use std::collections::BTreeSet;
use std::ops::Range;

use super::markdown::{item, on_one_line, paragraphs, with_code_masked, without_html_comments};
use super::phrases::PHRASES;
use super::references::{Reference, Repository, without_scheme};
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;

pub const SENTENCE_MARKS: [char; 3] = ['.', '!', '?'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cited {
    MissingBlocker,
    Unsettled,
    Settled,
}

fn opens_a_sentence_line_or_item(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or(before);
    line.is_empty()
        || (line.ends_with(char::is_whitespace)
            && (line.trim_end().ends_with(SENTENCE_MARKS) || item(line) == Some("")))
}

fn states_a_prerequisite(before_number: &str) -> bool {
    PHRASES.prerequisite.iter().any(|phrase| {
        before_number
            .strip_suffix(phrase)
            .is_some_and(opens_a_sentence_line_or_item)
    })
}

fn tells_history(before_number: &str) -> bool {
    let lowercase = before_number.to_ascii_lowercase();
    PHRASES.history.iter().any(|phrase| {
        lowercase
            .strip_suffix(phrase)
            .is_some_and(|before| !before.ends_with(|c: char| c.is_alphanumeric() || c == '-'))
    })
}

fn cited_as(prose: &str, reference: &Reference, native: &BTreeSet<String>) -> Cited {
    let is_native = reference
        .issue
        .as_ref()
        .is_some_and(|issue| native.contains(issue));
    if is_native {
        return Cited::Settled;
    }
    let (before, cited) = prose.split_at(reference.start);
    let before_number = before.trim_end();
    if !cited.starts_with('#') || before_number.len() == before.len() {
        Cited::Unsettled
    } else if states_a_prerequisite(before_number) {
        Cited::MissingBlocker
    } else if tells_history(before_number) {
        Cited::Settled
    } else {
        Cited::Unsettled
    }
}

pub fn sentence_at(text: &str, at: usize) -> Range<usize> {
    let ends: Vec<usize> = text
        .match_indices(SENTENCE_MARKS)
        .map(|(mark, _)| mark + 1)
        .filter(|end| text[*end..].starts_with(char::is_whitespace))
        .collect();
    let start = ends.iter().rfind(|end| **end <= at).copied().unwrap_or(0);
    let end = ends.iter().find(|end| **end > at).copied();
    start..end.unwrap_or(text.len())
}

pub fn prerequisites(record: &Assignment) -> Reading {
    let url = record.url.to_ascii_lowercase();
    let Some(repository) = Repository::of_issue(&url) else {
        return Reading {
            answer: Answer::Unknown,
            evidence: Vec::new(),
        };
    };
    let native: BTreeSet<String> = record
        .blocked_by
        .nodes
        .iter()
        .map(|blocker| without_scheme(&blocker.url).to_ascii_lowercase())
        .collect();
    let texts = std::iter::once((&record.url, &record.body)).chain(
        record
            .comments
            .iter()
            .map(|comment| (&comment.url, &comment.body)),
    );
    let mut cited: Vec<(Cited, Quote)> = Vec::new();
    for (url, text) in texts {
        for paragraph in paragraphs(&without_html_comments(text)) {
            let prose = with_code_masked(&paragraph);
            for reference in repository.references(&prose.to_ascii_lowercase()) {
                let sentence = paragraph[sentence_at(&prose, reference.start)].trim();
                let quote = Quote {
                    url: url.clone(),
                    text: on_one_line(sentence.trim_end_matches(SENTENCE_MARKS)),
                };
                let found = (cited_as(&prose, &reference, &native), quote);
                if !cited.contains(&found) {
                    cited.push(found);
                }
            }
        }
    }
    let has = |wanted: Cited| cited.iter().any(|(cited, _)| *cited == wanted);
    let (answer, shown, left_out) = if has(Cited::MissingBlocker) {
        let left_out = record.linked_issues_left_out;
        (Answer::No, Cited::MissingBlocker, left_out)
    } else if has(Cited::Unsettled) {
        (Answer::Unknown, Cited::Unsettled, 0)
    } else {
        (Answer::Yes, Cited::Settled, record.comments_left_out)
    };
    Reading {
        answer: if left_out > 0 {
            Answer::Unknown
        } else {
            answer
        },
        evidence: cited
            .into_iter()
            .filter(|(cited, _)| *cited == shown)
            .map(|(_, quote)| quote)
            .collect(),
    }
}
