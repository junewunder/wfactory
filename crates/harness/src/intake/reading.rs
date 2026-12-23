use serde::{Deserialize, Serialize};

use super::Assignment;
use super::assignment::{Comment, LinkedIssue, LinkedIssues, Reason, parse};
use super::voice::Voice;
use crate::NO_NEW_FAILURES;
use crate::arm::{Arm, fill};
use crate::red_base::RedBase;

pub const ANSWER_FORMAT: &str = r#"Answer with one JSON object and nothing else. Give every key. `proof` and `scope.in` name at least one thing each. `scope.out` and `decisions` may be [], which says that nothing is ruled out and that no decision is open. `whose` is "owner" for a decision the owner must make and "worker" for one left to whoever does the work.
{
  "outcome": "what is true once the work is done",
  "scope": {
    "in": ["something the work changes"],
    "out": ["something the work leaves alone"]
  },
  "decisions": [
    {"question": "a choice the assignment leaves open", "whose": "owner"}
  ],
  "proof": ["something that would show the work is done"]
}"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reading {
    pub outcome: String,
    pub scope: Scope,
    pub decisions: Vec<Decision>,
    pub proof: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scope {
    #[serde(rename = "in")]
    pub inside: Vec<String>,
    #[serde(rename = "out")]
    pub outside: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub question: String,
    pub whose: Decider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decider {
    Owner,
    Worker,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReading {
    outcome: Option<String>,
    scope: Option<RawScope>,
    decisions: Option<Vec<Decision>>,
    proof: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScope {
    #[serde(rename = "in")]
    inside: Option<Vec<String>>,
    #[serde(rename = "out")]
    outside: Option<Vec<String>>,
}

impl Reading {
    pub fn from_answer(answer: &str) -> Result<Reading, String> {
        let raw: RawReading = parse(unfenced(answer)).map_err(|error| {
            format!("the answer is not a reading: {error}. Answer in the JSON asked for")
        })?;
        let mut refusals = Vec::new();
        let scope = raw.scope.unwrap_or_default();
        let reading = Reading {
            outcome: given(raw.outcome, "outcome", &mut refusals),
            scope: Scope {
                inside: given(scope.inside, "scope.in", &mut refusals),
                outside: given(scope.outside, "scope.out", &mut refusals),
            },
            decisions: given(raw.decisions, "decisions", &mut refusals),
            proof: given(raw.proof, "proof", &mut refusals),
        };
        if refusals.is_empty() {
            refusals = reading.says_too_little();
        }
        if refusals.is_empty() {
            Ok(reading)
        } else {
            Err(refusals.join("\n"))
        }
    }

    fn says_too_little(&self) -> Vec<String> {
        let mut refusals = Vec::new();
        for (part, items) in [("scope.in", &self.scope.inside), ("proof", &self.proof)] {
            if items.is_empty() {
                refusals.push(format!(
                    "the answer's `{part}` is empty: name at least one thing"
                ));
            }
        }
        let questions = self.decisions.iter().map(|decision| &decision.question);
        let texts = std::iter::once(("outcome", &self.outcome))
            .chain(self.scope.inside.iter().map(|text| ("scope.in", text)))
            .chain(self.scope.outside.iter().map(|text| ("scope.out", text)))
            .chain(questions.map(|text| ("decisions", text)))
            .chain(self.proof.iter().map(|text| ("proof", text)));
        for (part, text) in texts {
            if text.trim().is_empty() {
                refusals.push(format!(
                    "the answer's `{part}` holds a blank text: write it, or drop it from its list"
                ));
            }
        }
        refusals
    }
}

fn given<T: Default>(part: Option<T>, name: &str, refusals: &mut Vec<String>) -> T {
    part.unwrap_or_else(|| {
        refusals.push(format!("the answer has no `{name}`: add it"));
        T::default()
    })
}

fn unfenced(answer: &str) -> &str {
    let answer = answer.trim();
    answer
        .strip_prefix("```json")
        .or_else(|| answer.strip_prefix("```"))
        .and_then(|rest| rest.strip_suffix("```"))
        .unwrap_or(answer)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub source: String,
    pub text: String,
}

impl Reference {
    pub fn of(assignment: &Assignment, arm: &Arm) -> Result<Reference, String> {
        let at = assignment.issue_ref()?.key();
        let Assignment {
            number: _,
            title,
            body,
            body_voice,
            state,
            url: _,
            labels,
            parent,
            reason,
            sub_issues,
            blocked_by,
            blocking,
            comments,
            comments_left_out,
            linked_issues_left_out,
            red_base,
        } = assignment;
        let task = fill(arm.wording.work, &[("issue", &at), ("feedback", "")]);
        let frame = fill(arm.wording.prompt, &[("rules", ""), ("task", &task)]);
        let mut parts = vec![
            part(
                "The issue",
                format!(
                    "{at}, {}, labels: {}",
                    state.to_lowercase(),
                    or_none(labels.join(", "))
                ),
            ),
            part("The issue's title", title),
            part(format!("The issue's body, by {}", who(*body_voice)), body),
        ];
        parts.extend(comments.iter().map(Part::of_comment));
        parts.push(part("The issue's parent, with its state", listed(parent)));
        parts.extend(reason.as_ref().map(Part::of_reason));
        parts.extend([
            part(
                "The issue's blockers, each with its state",
                all_listed(blocked_by),
            ),
            part(
                "The issues this one blocks, each with its state",
                all_listed(blocking),
            ),
            part(
                "The issue's sub-issues, each with its state",
                all_listed(sub_issues),
            ),
            part(
                "What was left out because another account wrote it",
                format!(
                    "{comments_left_out} comments and {linked_issues_left_out} linked issues, any of which may be a blocker"
                ),
            ),
        ]);
        parts.extend(Part::of_red_base(red_base));
        parts.extend([
            part("The ground rules every session is given", arm.rules.text()),
            part("The task every session is given", frame.trim()),
        ]);
        Ok(Reference { parts })
    }

    pub fn render(&self) -> String {
        self.parts
            .iter()
            .map(|part| format!("## {}\n\n{}\n", part.source, quoted(&part.text)))
            .collect::<Vec<String>>()
            .join("\n")
    }
}

impl Part {
    fn of_comment(comment: &Comment) -> Part {
        let Comment {
            author,
            association,
            created_at,
            edited,
            body,
            voice,
            url,
        } = comment;
        let voice = who(*voice);
        let author = author.as_deref().unwrap_or("unknown");
        let association = association.as_deref().unwrap_or("unknown");
        let written =
            created_at.map_or_else(|| "at an unknown time".to_owned(), |at| at.to_string());
        let edited = match edited {
            Some(true) => "edited since",
            Some(false) => "not edited since",
            None => "not known to be edited or not",
        };
        part(
            format!(
                "A comment on the issue by {voice} (account {author}, association {association}), written {written}, {edited}, {url}"
            ),
            body,
        )
    }

    fn of_red_base(red_base: &RedBase) -> Option<Part> {
        match red_base {
            RedBase::Strict => None,
            RedBase::Compare(names) => Some(part(
                "What the gate asks when tests already fail at the merge base",
                format!(
                    "{NO_NEW_FAILURES}. A failed test is named by an output line that matches {}",
                    names.pattern()
                ),
            )),
        }
    }

    fn of_reason(reason: &Reason) -> Part {
        match reason {
            Reason::ParentIssue { title, body, url } => part(
                format!("The parent issue, the reason for the request and not work to do, {url}"),
                format!("{title}\n\n{body}"),
            ),
            Reason::ParentUnread { why } => {
                part("Why the parent issue's wording was not given", why)
            }
        }
    }
}

fn part(source: impl Into<String>, text: impl Into<String>) -> Part {
    Part {
        source: source.into(),
        text: text.into(),
    }
}

fn who(voice: Option<Voice>) -> &'static str {
    match voice {
        Some(Voice::Owner) => "the owner",
        Some(Voice::Factory) => "the factory",
        Some(Voice::SomeoneElse) => "someone else",
        None => "an unknown voice",
    }
}

fn all_listed(issues: &LinkedIssues) -> String {
    let LinkedIssues {
        nodes,
        total_count: _,
    } = issues;
    listed(nodes)
}

fn listed<'a>(issues: impl IntoIterator<Item = &'a LinkedIssue>) -> String {
    or_none(
        issues
            .into_iter()
            .map(|issue| {
                let LinkedIssue {
                    id: _,
                    number: _,
                    state,
                    title,
                    url,
                } = issue;
                format!("{}: {title} ({url})", state.to_lowercase())
            })
            .collect::<Vec<String>>()
            .join("\n"),
    )
}

fn or_none(text: String) -> String {
    if text.is_empty() {
        "none".to_owned()
    } else {
        text
    }
}

fn quoted(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect::<Vec<String>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
