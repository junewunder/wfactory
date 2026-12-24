use std::path::Path;

use super::decisions::Headed;
use super::voice::Voice;
use crate::chosen_tests::CheckedBy;
use crate::red_base::RedBase;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wf::{IssueRef, NOT_THE_FACTORYS_WORDS, Timestamp, Trusted};

pub const RAW_FIELDS: &str =
    "id,number,title,body,state,url,labels,comments,parent,subIssues,blockedBy,blocking";
pub const PARENT_FIELDS: &str = "id,title,body,url";
const PARENT_BY_ANOTHER_ACCOUNT: &str =
    "another account wrote its text or edited it last, so it is left out";
const PARENT_BODY_BLANK: &str = "its body is blank, so it states no reason";
pub const ASSOCIATION_QUERY: &str =
    "query=query CommentAssociation($id:ID!){node(id:$id){... on Comment{authorAssociation}}}";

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
    #[serde(default)]
    pub comments_left_out: usize,
    #[serde(default)]
    pub linked_issues_left_out: usize,
    #[serde(default, skip_serializing_if = "RedBase::is_strict")]
    pub red_base: RedBase,
    #[serde(default, skip_serializing_if = "CheckedBy::is_whole")]
    pub checked_by: CheckedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub author: Option<String>,
    pub association: Option<String>,
    pub created_at: Option<Timestamp>,
    pub edited: Option<bool>,
    pub body: String,
    pub voice: Option<Voice>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    ParentIssue {
        title: String,
        body: String,
        url: String,
    },
    ParentUnread {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedIssue {
    pub id: String,
    pub number: u64,
    pub state: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedIssues {
    pub nodes: Vec<LinkedIssue>,
    pub total_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssue {
    id: String,
    number: u64,
    title: String,
    body: String,
    state: String,
    url: String,
    labels: Vec<RawLabel>,
    #[serde(deserialize_with = "Option::deserialize")]
    parent: Option<LinkedIssue>,
    sub_issues: LinkedIssues,
    blocked_by: LinkedIssues,
    blocking: LinkedIssues,
    comments: Vec<RawComment>,
}

#[derive(Deserialize)]
struct RawParent {
    id: String,
    title: String,
    body: String,
    url: String,
}

#[derive(Deserialize)]
struct RawLabel {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    id: String,
    #[serde(deserialize_with = "Option::deserialize")]
    author: Option<RawAuthor>,
    author_association: String,
    created_at: Timestamp,
    includes_created_edit: bool,
    body: String,
    url: String,
}

#[derive(Deserialize)]
struct RawAuthor {
    login: String,
}

pub enum ParentAnswer {
    Answered(String),
    Unread { why: String },
}

#[derive(Deserialize)]
struct RawAssociation {
    data: RawData,
}

#[derive(Deserialize)]
struct RawData {
    node: RawNode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawNode {
    author_association: String,
}

impl Assignment {
    pub fn from_raw(
        answer: &str,
        claimed: u64,
        read_parent: impl FnOnce(&LinkedIssue) -> Result<ParentAnswer, String>,
        trusted: impl FnOnce(&[&str]) -> Result<Trusted, String>,
        association_answer: impl FnOnce(&str) -> Result<String, String>,
    ) -> Result<Assignment, String> {
        let mut raw: RawIssue = parse(answer)
            .map_err(|error| format!("gh's answer is not a complete issue: {error}"))?;
        if raw.number != claimed {
            return Err(format!(
                "gh answered with issue {} when issue {claimed} was claimed. Requeue the unit once `gh issue view {claimed} --json number` answers {claimed}",
                raw.number
            ));
        }
        if raw.title.trim().is_empty() {
            return Err(
                "its title is empty. Give the issue a title, then requeue the unit".to_owned(),
            );
        }
        for (field, linked) in [
            ("subIssues", &raw.sub_issues),
            ("blockedBy", &raw.blocked_by),
            ("blocking", &raw.blocking),
        ] {
            let listed = linked.nodes.len();
            if listed < linked.total_count {
                return Err(format!(
                    "gh's answer is cut short: `{field}` lists {listed} of {} issues. Requeue the unit once `gh issue view --json {field}` lists them all",
                    linked.total_count
                ));
            }
        }
        let parent_answer = raw.parent.as_ref().map(read_parent).transpose()?;
        let trusted = trusted(&raw.ids())?;
        if !trusted.text(&raw.id) {
            return Err(NOT_THE_FACTORYS_WORDS.to_owned());
        }
        let reason = raw
            .parent
            .as_ref()
            .zip(parent_answer)
            .map(|(parent, answer)| Reason::from_parent(parent, answer, &trusted));
        let (comments_left_out, linked_issues_left_out) = raw.leave_out_others(&trusted);
        if raw.says_nothing() {
            return Err(format!(
                "its body is empty and no comment the factory reads says anything ({comments_left_out} left out). Write the work in the issue's body, then requeue the unit"
            ));
        }
        let association = parse::<RawAssociation>(&association_answer(&raw.id)?)
            .map_err(|error| {
                format!("gh's answer does not say how the issue's author is associated with the repository: {error}")
            })?
            .data
            .node
            .author_association;
        Ok(Assignment {
            number: raw.number,
            title: raw.title,
            body_voice: Some(Voice::of(&raw.body, &association)),
            body: raw.body,
            state: raw.state,
            url: raw.url,
            labels: raw.labels.into_iter().map(|label| label.name).collect(),
            parent: raw.parent,
            reason,
            sub_issues: raw.sub_issues,
            blocked_by: raw.blocked_by,
            blocking: raw.blocking,
            comments: raw.comments.into_iter().map(Comment::from).collect(),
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

impl Reason {
    fn from_parent(parent: &LinkedIssue, answer: ParentAnswer, trusted: &Trusted) -> Reason {
        let unread = |why: String| Reason::ParentUnread { why };
        if !trusted.text(&parent.id) {
            return unread(PARENT_BY_ANOTHER_ACCOUNT.to_owned());
        }
        let answer = match answer {
            ParentAnswer::Answered(answer) => answer,
            ParentAnswer::Unread { why } => return unread(why),
        };
        match parse::<RawParent>(&answer) {
            Err(error) => unread(format!("gh's answer is not a complete issue: {error}")),
            Ok(read) if read.id != parent.id => unread(format!(
                "gh answered with issue {} where the parent is {}",
                read.id, parent.id
            )),
            Ok(read) if read.body.trim().is_empty() => unread(PARENT_BODY_BLANK.to_owned()),
            Ok(RawParent {
                title, body, url, ..
            }) => Reason::ParentIssue { title, body, url },
        }
    }
}

impl RawIssue {
    fn ids(&self) -> Vec<&str> {
        let linked = [&self.sub_issues, &self.blocked_by, &self.blocking];
        std::iter::once(&self.id)
            .chain(self.parent.iter().map(|parent| &parent.id))
            .chain(
                linked
                    .into_iter()
                    .flat_map(|list| &list.nodes)
                    .map(|issue| &issue.id),
            )
            .chain(self.comments.iter().map(|comment| &comment.id))
            .map(String::as_str)
            .collect()
    }

    fn says_nothing(&self) -> bool {
        std::iter::once(&self.body)
            .chain(self.comments.iter().map(|comment| &comment.body))
            .all(|text| text.trim().is_empty())
    }

    fn leave_out_others(&mut self, trusted: &Trusted) -> (usize, usize) {
        let comments = self.comments.len();
        self.comments.retain(|comment| trusted.comment(&comment.id));
        let mut linked = usize::from(self.parent.take_if(|it| !trusted.text(&it.id)).is_some());
        for list in [
            &mut self.sub_issues,
            &mut self.blocked_by,
            &mut self.blocking,
        ] {
            let all = list.nodes.len();
            list.nodes.retain(|issue| trusted.text(&issue.id));
            list.total_count = list.nodes.len();
            linked += all - list.nodes.len();
        }
        (comments - self.comments.len(), linked)
    }
}

impl From<RawComment> for Comment {
    fn from(raw: RawComment) -> Comment {
        Comment {
            author: raw.author.map(|author| author.login),
            voice: Some(Voice::of(&raw.body, &raw.author_association)),
            association: Some(raw.author_association),
            created_at: Some(raw.created_at),
            edited: Some(raw.includes_created_edit),
            body: raw.body,
            url: raw.url,
        }
    }
}

pub(super) fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    if text.trim().is_empty() {
        return Err("the text is empty".to_owned());
    }
    let mut json = serde_json::Deserializer::from_str(text);
    let parsed = serde_path_to_error::deserialize(&mut json).map_err(
        |error: serde_path_to_error::Error<serde_json::Error>| {
            if error.inner().is_eof() {
                format!("the text is cut short: {error}")
            } else {
                error.to_string()
            }
        },
    )?;
    json.end().map_err(|error| error.to_string())?;
    Ok(parsed)
}
