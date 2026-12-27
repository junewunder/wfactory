use std::path::Path;

use super::decisions::Headed;
use crate::chosen_tests::CheckedBy;
use crate::red_base::RedBase;
use issue_reading::voice::Voice;
use issue_reading::{Comment, LinkedIssue, LinkedIssues, NOT_COMPLETE, Part, Reason, Seen, parse};
use serde::{Deserialize, Serialize};
use wf::{IssueRef, NOT_THE_FACTORYS_WORDS};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Assignment {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub body_voice: Option<Voice>,
    pub state: String,
    pub url: String,
    pub labels: Vec<String>,
    pub parent: Option<LinkedIssue>,
    #[serde(
        default,
        rename = "reasonForRequestNotWorkToDo",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<Reason>,
    pub sub_issues: LinkedIssues,
    pub blocked_by: LinkedIssues,
    pub blocking: LinkedIssues,
    pub comments: Vec<Comment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pull_requests_beside_claim: Vec<tracker::FencePullRequest>,
    #[serde(default)]
    pub comments_left_out: usize,
    #[serde(default)]
    pub linked_issues_left_out: usize,
    #[serde(default, skip_serializing_if = "RedBase::is_strict")]
    pub red_base: RedBase,
    #[serde(default, skip_serializing_if = "CheckedBy::is_whole")]
    pub checked_by: CheckedBy,
}

impl Assignment {
    pub fn from_contribution(
        original: lane::Contribution,
        title: &str,
        red_base: RedBase,
        checked_by: CheckedBy,
    ) -> Assignment {
        let empty = LinkedIssues {
            nodes: Vec::new(),
            total_count: 0,
        };
        let comments_left_out = usize::from(original.text.is_none());
        let comments = original
            .text
            .into_iter()
            .map(|body| Comment {
                author: Some(original.author.clone()),
                association: None,
                created_at: None,
                edited: None,
                body,
                voice: None,
                url: original.url.clone(),
            })
            .collect();
        Assignment {
            number: original.number,
            title: title.to_owned(),
            body: format!(
                "Finish pull request #{} by @{} from the confirmed commit {}. Keep the contributor's commits.\n\nThe maintainer @{} asks for the following work.\n\n{}",
                original.number,
                original.author,
                original.head,
                original.confirmed_by,
                original.note
            ),
            body_voice: None,
            state: String::from("OPEN"),
            url: original.url,
            labels: Vec::new(),
            parent: None,
            reason: None,
            sub_issues: empty.clone(),
            blocked_by: empty.clone(),
            blocking: empty,
            comments,
            pull_requests_beside_claim: Vec::new(),
            comments_left_out,
            linked_issues_left_out: 0,
            red_base,
            checked_by,
        }
    }

    #[cfg(test)]
    pub fn from_raw(
        answer: &str,
        claimed: u64,
        read_parent: impl FnOnce(&LinkedIssue) -> Result<issue_reading::ParentAnswer, String>,
        trusted: impl FnOnce(&[&str]) -> Result<wf::Trusted, String>,
        association_answer: impl FnOnce(&str) -> Result<String, String>,
    ) -> Result<Assignment, String> {
        Seen::from_answers(answer, read_parent, trusted, association_answer)
            .and_then(|seen| Assignment::of_a_unit(seen, claimed))
    }

    pub fn of_a_unit(seen: Seen, claimed: u64) -> Result<Assignment, String> {
        let Seen {
            answer,
            reason,
            trusted,
            body_voice,
        } = seen;
        if answer.number != claimed {
            return Err(format!(
                "gh answered with issue {} when issue {claimed} was claimed. Requeue the unit once `gh issue view {claimed} --json number` answers {claimed}",
                answer.number
            ));
        }
        if answer.title.trim().is_empty() {
            return Err(
                "its title is empty. Give the issue a title, then requeue the unit".to_owned(),
            );
        }
        let parent = whole("parent", answer.parent)?;
        let sub_issues = whole_list("subIssues", answer.sub_issues)?;
        let blocked_by = whole_list("blockedBy", answer.blocked_by)?;
        let blocking = whole_list("blocking", answer.blocking)?;
        if body_voice.is_none() {
            return Err(NOT_THE_FACTORYS_WORDS.to_owned());
        }
        let mut linked_issues_left_out = 0;
        let mut heard = |list: LinkedIssues| {
            let all = list.nodes.len();
            let nodes: Vec<LinkedIssue> = list
                .nodes
                .into_iter()
                .filter(|issue| trusted.text(&issue.id))
                .collect();
            linked_issues_left_out += all - nodes.len();
            LinkedIssues {
                total_count: nodes.len(),
                nodes,
            }
        };
        let (sub_issues, blocked_by, blocking) =
            (heard(sub_issues), heard(blocked_by), heard(blocking));
        let heard_parent = parent.clone().filter(|parent| trusted.text(&parent.id));
        linked_issues_left_out += usize::from(parent.is_some() && heard_parent.is_none());
        let all_comments = answer.comments.len();
        let comments: Vec<Comment> = answer
            .comments
            .into_iter()
            .filter(|said| trusted.comment(&said.id))
            .map(|said| said.comment)
            .collect();
        let comments_left_out = all_comments - comments.len();
        let says_nothing = std::iter::once(&answer.body)
            .chain(comments.iter().map(|comment| &comment.body))
            .all(|text| text.trim().is_empty());
        if says_nothing {
            return Err(format!(
                "its body is empty and no comment the factory reads says anything ({comments_left_out} left out). Write the work in the issue's body, then requeue the unit"
            ));
        }
        Ok(Assignment {
            number: answer.number,
            title: answer.title,
            body: answer.body,
            body_voice,
            state: answer.state,
            url: answer.url,
            labels: answer.labels,
            parent: heard_parent,
            reason,
            sub_issues,
            blocked_by,
            blocking,
            comments,
            pull_requests_beside_claim: Vec::new(),
            comments_left_out,
            linked_issues_left_out,
            red_base: RedBase::Strict,
            checked_by: CheckedBy::WholeCheck,
        })
    }

    pub fn from_gathered(text: &str) -> Result<Assignment, String> {
        parse(text)
    }

    pub fn read(path: &Path) -> Result<Assignment, String> {
        std::fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|text| Assignment::from_gathered(&text))
            .map_err(|error| format!("cannot read the issue in {}: {error}", path.display()))
    }

    pub fn texts(&self) -> Vec<&str> {
        std::iter::once(&self.body)
            .chain(self.comments.iter().map(|comment| &comment.body))
            .map(String::as_str)
            .collect()
    }

    pub fn issue_ref(&self) -> Result<IssueRef, String> {
        let number = self.number;
        self.url
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .and_then(|(_, path)| path.strip_suffix(&format!("/issues/{number}")))
            .filter(|repo| {
                repo.split_once('/').is_some_and(|(owner, name)| {
                    !owner.is_empty() && !name.is_empty() && !name.contains('/')
                })
            })
            .map(|repo| IssueRef {
                repo: repo.to_owned(),
                number,
            })
            .ok_or_else(|| {
                format!(
                    "the url of issue {number} is {:?}: write it as https://github.com/OWNER/REPO/issues/{number}",
                    self.url
                )
            })
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(&Headed::by_its_decisions(self)).map_err(|error| error.to_string())
    }
}

fn whole<T>(field: &str, part: Part<T>) -> Result<T, String> {
    match part {
        Part::Read(read) => Ok(read),
        Part::Unread(why) => Err(format!("{NOT_COMPLETE}: `{field}`: {why}")),
    }
}

fn whole_list(field: &str, list: Part<LinkedIssues>) -> Result<LinkedIssues, String> {
    let list = whole(field, list)?;
    match list.cut() {
        Some((listed, total)) => Err(format!(
            "gh's answer is cut short: `{field}` lists {listed} of {total} issues. Requeue the unit once `gh issue view --json {field}` lists them all"
        )),
        None => Ok(list),
    }
}
