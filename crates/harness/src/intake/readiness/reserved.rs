use std::collections::BTreeSet;

use super::markdown::{BlockQuotes, passages, without_html_comments};
use super::phrases::{PHRASES, says_any};
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;
use crate::intake::assignment::Comment;
use crate::intake::voice::Voice;

const WORDS_IN_A_KEY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedDecision<'a> {
    pub key: String,
    pub passage: String,
    pub stands_in: StandsIn<'a>,
    pub since_then: SinceThen<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandsIn<'a> {
    Body,
    Comment(&'a Comment),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinceThen<'a> {
    Unanswered,
    OwnerSpokeAfter(Vec<&'a Comment>),
}

impl SinceThen<'_> {
    fn after(record: &Assignment, reserving: Option<usize>) -> SinceThen<'_> {
        let spoke: Vec<&Comment> = record
            .comments
            .iter()
            .enumerate()
            .filter(|(at, comment)| {
                comment.voice == Some(Voice::Owner)
                    && reserving
                        .is_none_or(|reserving| is_written_after(&record.comments, *at, reserving))
            })
            .map(|(_, comment)| comment)
            .collect();
        if spoke.is_empty() {
            SinceThen::Unanswered
        } else {
            SinceThen::OwnerSpokeAfter(spoke)
        }
    }
}

fn is_written_after(comments: &[Comment], at: usize, reserving: usize) -> bool {
    match (comments[at].created_at, comments[reserving].created_at) {
        (Some(this), Some(other)) if this != other => this > other,
        _ => at > reserving,
    }
}

fn first_words(text: &str) -> String {
    text.replace(['\'', '’'], "")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(WORDS_IN_A_KEY)
        .collect::<Vec<&str>>()
        .join("-")
}

fn unused_key(wanted: String, used: &mut BTreeSet<String>) -> String {
    let mut key = wanted.clone();
    let mut nth = 2;
    while !used.insert(key.clone()) {
        key = format!("{wanted}~{nth}");
        nth += 1;
    }
    key
}

pub fn reserved_decisions(record: &Assignment) -> Vec<ReservedDecision<'_>> {
    let comments = record.comments.iter().enumerate().map(|(at, comment)| {
        let id = comment
            .url
            .rsplit_once('#')
            .map_or(comment.url.as_str(), |(_, id)| id);
        (
            id,
            &comment.body,
            BlockQuotes::Skipped,
            StandsIn::Comment(comment),
            Some(at),
        )
    });
    let body = (
        "body",
        &record.body,
        BlockQuotes::Read,
        StandsIn::Body,
        None,
    );
    let mut keys = BTreeSet::new();
    let mut decisions = Vec::new();
    for (place, text, quotes, stands_in, at) in std::iter::once(body).chain(comments) {
        let text = without_html_comments(text);
        for passage in passages(&text, quotes, |words| {
            says_any(words, PHRASES.reserved_for_the_owner)
        }) {
            let wanted = format!("{place}/{}", first_words(&passage.opens));
            decisions.push(ReservedDecision {
                key: unused_key(wanted, &mut keys),
                passage: passage.text.to_owned(),
                stands_in,
                since_then: SinceThen::after(record, at),
            });
        }
    }
    decisions
}

pub fn unanswered_choice(record: &Assignment) -> Reading {
    let decisions = reserved_decisions(record);
    let quote = |decision: &ReservedDecision<'_>| Quote {
        url: match decision.stands_in {
            StandsIn::Body => record.url.clone(),
            StandsIn::Comment(comment) => comment.url.clone(),
        },
        text: decision.passage.clone(),
    };
    let unanswered: Vec<Quote> = decisions
        .iter()
        .filter(|decision| decision.since_then == SinceThen::Unanswered)
        .map(quote)
        .collect();
    let answer = match (decisions.is_empty(), unanswered.is_empty()) {
        (true, _) => Answer::No,
        (false, true) => Answer::Unknown,
        (false, false) => Answer::Yes,
    };
    Reading {
        answer,
        evidence: if unanswered.is_empty() {
            decisions
                .iter()
                .flat_map(|it| spoken(it, quote(it)))
                .collect()
        } else {
            unanswered
        },
    }
}

fn spoken(decision: &ReservedDecision<'_>, passage: Quote) -> Vec<Quote> {
    let comments = match &decision.since_then {
        SinceThen::Unanswered => &[][..],
        SinceThen::OwnerSpokeAfter(comments) => comments,
    };
    std::iter::once(passage)
        .chain(comments.iter().map(|comment| {
            Quote {
                url: comment.url.clone(),
                text: comment
                    .body
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
            }
        }))
        .collect()
}
