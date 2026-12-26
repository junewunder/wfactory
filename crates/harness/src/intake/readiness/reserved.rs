use std::collections::BTreeSet;

use super::markdown::{BlockQuotes, passages, without_html_comments};
use super::phrases::{PHRASES, says_any};
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;
use crate::intake::voice::Voice;
use issue_reading::Comment;

const WORDS_IN_A_KEY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedDecision<'a> {
    pub key: String,
    pub passage: String,
    pub stands_in: StandsIn<'a>,
    pub since_then: SinceThen<'a>,
    pub discussed_before_the_approver: Vec<&'a Comment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandsIn<'a> {
    Body,
    Comment(&'a Comment),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinceThen<'a> {
    Unanswered,
    ApproverSpokeAfter(Vec<&'a Comment>),
}

impl<'a> SinceThen<'a> {
    fn of(record: &'a Assignment, approvers_words: &[usize]) -> SinceThen<'a> {
        if approvers_words.is_empty() {
            SinceThen::Unanswered
        } else {
            SinceThen::ApproverSpokeAfter(
                approvers_words
                    .iter()
                    .map(|at| &record.comments[*at])
                    .collect(),
            )
        }
    }
}

fn approvers_words_after(record: &Assignment, reserving: Option<usize>) -> Vec<usize> {
    (0..record.comments.len())
        .filter(|at| {
            record.comments[*at]
                .voice
                .is_some_and(Voice::speaks_for_project)
                && is_written_after(&record.comments, *at, reserving)
        })
        .collect()
}

fn discussed_before<'a>(
    record: &'a Assignment,
    approvers_words: &[usize],
    reserving: Option<usize>,
) -> Vec<&'a Comment> {
    record
        .comments
        .iter()
        .enumerate()
        .filter(|(at, comment)| {
            (!comment.voice.is_some_and(Voice::speaks_for_project) || reserving == Some(*at))
                && approvers_words
                    .iter()
                    .any(|word| is_written_after(&record.comments, *word, Some(*at)))
        })
        .map(|(_, comment)| comment)
        .collect()
}

fn is_written_after(comments: &[Comment], at: usize, reserving: Option<usize>) -> bool {
    reserving.is_none_or(|reserving| {
        match (comments[at].created_at, comments[reserving].created_at) {
            (Some(this), Some(other)) if this != other => this > other,
            _ => at > reserving,
        }
    })
}

struct Reserving<'a> {
    place: &'a str,
    stands_in: StandsIn<'a>,
    at: Option<usize>,
    passages: Vec<ReservingPassage>,
}

struct ReservingPassage {
    first_words: String,
    text: String,
}

fn reserving_passages(text: &str, quotes: BlockQuotes) -> Vec<ReservingPassage> {
    passages(&without_html_comments(text), quotes, |words| {
        says_any(words, PHRASES.reserved_for_the_owner)
    })
    .into_iter()
    .map(|passage| ReservingPassage {
        first_words: first_words(&passage.opens),
        text: passage.text.to_owned(),
    })
    .collect()
}

fn without_approvers_replies<'a>(
    record: &'a Assignment,
    mut reserving: Vec<Reserving<'a>>,
) -> Vec<Reserving<'a>> {
    let first = reserving.iter().map(|it| it.at).reduce(|first, next| {
        let next_is_older = first.is_some_and(|at| is_written_after(&record.comments, at, next));
        if next_is_older { next } else { first }
    });
    if let Some(first) = first {
        reserving.retain(|it| {
            it.at.is_none_or(|at| {
                !record.comments[at]
                    .voice
                    .is_some_and(Voice::speaks_for_project)
                    || !is_written_after(&record.comments, at, first)
            })
        });
    }
    reserving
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
    let body = Reserving {
        place: "body",
        stands_in: StandsIn::Body,
        at: None,
        passages: reserving_passages(&record.body, BlockQuotes::Read),
    };
    let comments = record
        .comments
        .iter()
        .enumerate()
        .map(|(at, comment)| Reserving {
            place: comment
                .url
                .rsplit_once('#')
                .map_or(comment.url.as_str(), |(_, id)| id),
            stands_in: StandsIn::Comment(comment),
            at: Some(at),
            passages: reserving_passages(&comment.body, BlockQuotes::Skipped),
        });
    let reserving = std::iter::once(body)
        .chain(comments)
        .filter(|it| !it.passages.is_empty())
        .collect();
    let mut keys = BTreeSet::new();
    let mut decisions = Vec::new();
    for from in without_approvers_replies(record, reserving) {
        let approvers_words = approvers_words_after(record, from.at);
        for passage in from.passages {
            let wanted = format!("{}/{}", from.place, passage.first_words);
            decisions.push(ReservedDecision {
                key: unused_key(wanted, &mut keys),
                passage: passage.text,
                stands_in: from.stands_in,
                since_then: SinceThen::of(record, &approvers_words),
                discussed_before_the_approver: discussed_before(record, &approvers_words, from.at),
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
        SinceThen::ApproverSpokeAfter(comments) => comments,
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
