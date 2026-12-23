use serde::Serialize;
use wf::Timestamp;

use super::Assignment;
use super::assignment::Comment;
use super::readiness::reserved::{ReservedDecision, SinceThen, StandsIn, reserved_decisions};

pub const NOT_THE_WORKERS: &str =
    "no later comment is known to be the owner's, and the choice is not the worker's to make";
pub const OWNER_SPOKE: &str =
    "the owner commented later, and whether those words settle the choice is not judged here";
pub const EARLIER_PROPOSALS: &str = "options for this decision in these texts were discussed before the owner's latest words, so they are earlier proposals";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Headed<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reserved_decisions: Vec<Decision<'a>>,
    #[serde(flatten)]
    record: &'a Assignment,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Decision<'a> {
    reservation: Reservation<'a>,
    scope: String,
    #[serde(flatten)]
    since_then: Since<'a>,
}

#[derive(Serialize)]
struct Reservation<'a> {
    quote: String,
    url: &'a str,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Since<'a> {
    Unanswered {
        meaning: &'static str,
    },
    OwnerSpokeLater {
        meaning: &'static str,
        owners_later_words: Vec<Words<'a>>,
        earlier_proposals: EarlierProposals<'a>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Words<'a> {
    body: &'a str,
    url: &'a str,
    created_at: Option<Timestamp>,
}

#[derive(Serialize)]
struct EarlierProposals<'a> {
    meaning: &'static str,
    texts: Vec<&'a str>,
}

impl<'a> Headed<'a> {
    pub fn by_its_decisions(record: &'a Assignment) -> Headed<'a> {
        Headed {
            reserved_decisions: reserved_decisions(record)
                .into_iter()
                .map(|decision| Decision::of(record, decision))
                .collect(),
            record,
        }
    }
}

impl<'a> Decision<'a> {
    fn of(record: &'a Assignment, decision: ReservedDecision<'a>) -> Decision<'a> {
        Decision {
            reservation: Reservation {
                quote: decision.passage,
                url: match decision.stands_in {
                    StandsIn::Body => &record.url,
                    StandsIn::Comment(comment) => &comment.url,
                },
            },
            scope: format!("this issue only: {}", record.url),
            since_then: match decision.since_then {
                SinceThen::Unanswered => Since::Unanswered {
                    meaning: NOT_THE_WORKERS,
                },
                SinceThen::OwnerSpokeAfter(comments) => Since::OwnerSpokeLater {
                    meaning: OWNER_SPOKE,
                    owners_later_words: comments.into_iter().map(Words::from).collect(),
                    earlier_proposals: EarlierProposals {
                        meaning: EARLIER_PROPOSALS,
                        texts: std::iter::once(&record.url)
                            .chain(
                                decision
                                    .discussed_before_the_owner
                                    .into_iter()
                                    .map(|comment| &comment.url),
                            )
                            .map(String::as_str)
                            .collect(),
                    },
                },
            },
        }
    }
}

impl<'a> From<&'a Comment> for Words<'a> {
    fn from(comment: &'a Comment) -> Words<'a> {
        Words {
            body: &comment.body,
            url: &comment.url,
            created_at: comment.created_at,
        }
    }
}

#[cfg(test)]
mod tests;
