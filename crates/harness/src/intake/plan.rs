use serde::{Deserialize, Serialize};
use wf::{Answer, QuestionId, Reply};

use super::Assignment;
use super::readiness::reserved::{ReservedDecision, SinceThen, reserved_decisions};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub approach: String,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub what: String,
    pub decision: Decision,
    pub reservation: Option<Citation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Pick(String),
    LeaveToOwner,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Citation {
    pub key: String,
    pub answered_by: Option<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    OwnerComment(String),
    Question(QuestionId),
}

impl Plan {
    pub fn check(&self, assignment: &Assignment, unit_answers: &[Answer]) -> Result<(), String> {
        let mut refusals = Vec::new();
        for reserved in reserved_decisions(assignment) {
            let mut listed = false;
            for choice in &self.choices {
                let Some(citation) = &choice.reservation else {
                    continue;
                };
                if citation.key != reserved.key {
                    continue;
                }
                listed = true;
                if let Decision::Pick(pick) = &choice.decision
                    && !citation.answers(&reserved.since_then, unit_answers)
                {
                    refusals.push(refusal(
                        &reserved,
                        &format!(
                            "The plan picks {pick:?} for {:?} without an answer",
                            choice.what
                        ),
                    ));
                }
            }
            if !listed {
                refusals.push(refusal(&reserved, "The plan omits this choice"));
            }
        }
        if refusals.is_empty() {
            Ok(())
        } else {
            Err(refusals.join("\n"))
        }
    }
}

impl Citation {
    fn answers(&self, since_then: &SinceThen<'_>, unit_answers: &[Answer]) -> bool {
        match (&self.answered_by, since_then) {
            (Some(Source::OwnerComment(url)), SinceThen::ApproverSpokeAfter(comments)) => {
                comments.iter().any(|comment| comment.url == *url)
            }
            (Some(Source::Question(id)), _) => unit_answers.iter().any(|answer| {
                answer.question == *id && !matches!(answer.reply, Reply::Defaulted { .. })
            }),
            (Some(Source::OwnerComment(_)), SinceThen::Unanswered) | (None, _) => false,
        }
    }
}

fn refusal(reserved: &ReservedDecision<'_>, why: &str) -> String {
    format!(
        "The issue reserves `{}` for the project.\n“{}”\n{why}. List it by key and cite a project approver's later comment or one of this unit's answers if it settles the choice. Otherwise, leave it to the project and plan the part that does not depend on it.",
        reserved.key, reserved.passage
    )
}

#[cfg(test)]
mod tests;
