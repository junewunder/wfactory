use serde::Serialize;
use wf::Timestamp;

use super::Assignment;
use super::readiness::reserved::{ReservedDecision, SinceThen, StandsIn, reserved_decisions};
use issue_reading::Comment;

pub const NOT_THE_WORKERS: &str =
    "No known project approver commented later. The choice is not the worker's to make.";
pub const APPROVER_SPOKE: &str =
    "One or more project approvers commented later. Check whether their words settle the choice.";
pub const EARLIER_PROPOSALS: &str = "These texts discuss options before the latest comment by a project approver. Treat them as earlier proposals.";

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
    ApproverSpokeLater {
        meaning: &'static str,
        approvers_later_words: Vec<Words<'a>>,
        earlier_proposals: EarlierProposals<'a>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Words<'a> {
    author: Option<&'a str>,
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
                SinceThen::ApproverSpokeAfter(comments) => Since::ApproverSpokeLater {
                    meaning: APPROVER_SPOKE,
                    approvers_later_words: comments.into_iter().map(Words::from).collect(),
                    earlier_proposals: EarlierProposals {
                        meaning: EARLIER_PROPOSALS,
                        texts: std::iter::once(&record.url)
                            .chain(
                                decision
                                    .discussed_before_the_approver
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
            author: comment.author.as_deref(),
            body: &comment.body,
            url: &comment.url,
            created_at: comment.created_at,
        }
    }
}

#[cfg(test)]
mod tests;
