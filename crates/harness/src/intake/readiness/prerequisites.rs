use std::collections::BTreeSet;
use std::ops::Range;

use super::markdown::{paragraphs, with_code_masked, without_html_comments};
use super::phrases::PHRASES;
use super::references::{Repository, before_reference, without_scheme};
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;

const SENTENCE_ENDS: [&str; 4] = [". ", "! ", "? ", "; "];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cited {
    MissingBlocker,
    NativeBlocker,
    History,
    Unclear,
}

fn longest_phrase_ending(text: &str, phrases: &[&str]) -> usize {
    phrases
        .iter()
        .filter(|phrase| {
            text.strip_suffix(**phrase)
                .is_some_and(|before| !before.ends_with(|c: char| c.is_alphanumeric() || c == '-'))
        })
        .map(|phrase| phrase.len())
        .max()
        .unwrap_or(0)
}

fn cited_as(before: &str, issue: Option<&String>, native: &BTreeSet<String>) -> Cited {
    if issue.is_some_and(|issue| native.contains(issue)) {
        return Cited::NativeBlocker;
    }
    let before = before_reference(before);
    let history = longest_phrase_ending(before, PHRASES.history);
    let prerequisite = longest_phrase_ending(before, PHRASES.prerequisite);
    if history > prerequisite {
        Cited::History
    } else if prerequisite > 0 && issue.is_some() {
        Cited::MissingBlocker
    } else {
        Cited::Unclear
    }
}

fn sentence_at(text: &str, at: usize) -> Range<usize> {
    let ends = || SENTENCE_ENDS.iter();
    let start = ends()
        .filter_map(|end| text[..at].rfind(end).map(|found| found + end.len()))
        .max()
        .unwrap_or(0);
    let end = ends()
        .filter_map(|end| text[at..].find(end).map(|found| at + found))
        .min()
        .unwrap_or(text.len());
    start..end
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
            let prose = with_code_masked(&paragraph).to_ascii_lowercase();
            for reference in repository.references(&prose) {
                let before = &prose[..reference.start];
                let sentence = &paragraph[sentence_at(&prose, reference.start)];
                cited.push((
                    cited_as(before, reference.issue.as_ref(), &native),
                    Quote {
                        url: url.clone(),
                        text: sentence.trim_end_matches(['.', '!', '?', ';']).to_owned(),
                    },
                ));
            }
        }
    }
    let quotes = |wanted: &[Cited]| {
        let mut quotes: Vec<Quote> = Vec::new();
        for (_, quote) in cited.iter().filter(|(cited, _)| wanted.contains(cited)) {
            if !quotes.contains(quote) {
                quotes.push(quote.clone());
            }
        }
        quotes
    };
    let (settled, left_out, evidence) = [
        (
            Answer::No,
            record.linked_issues_left_out,
            Cited::MissingBlocker,
        ),
        (Answer::Unknown, 0, Cited::Unclear),
    ]
    .into_iter()
    .map(|(answer, left_out, wanted)| (answer, left_out, quotes(&[wanted])))
    .find(|(_, _, evidence)| !evidence.is_empty())
    .unwrap_or_else(|| {
        let settled = quotes(&[Cited::NativeBlocker, Cited::History]);
        (Answer::Yes, record.comments_left_out, settled)
    });
    Reading {
        answer: if left_out > 0 {
            Answer::Unknown
        } else {
            settled
        },
        evidence,
    }
}
