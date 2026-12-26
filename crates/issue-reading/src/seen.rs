use lane::Trusted;
use serde::{Deserialize, Serialize};

use crate::answer::{Answer, LinkedIssue, NOT_COMPLETE, parse};
use crate::voice::Voice;

const PARENT_BY_ANOTHER_ACCOUNT: &str =
    "another account wrote its text or edited it last, so it is left out";
const PARENT_BODY_BLANK: &str = "its body is blank, so it states no reason";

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

pub enum ParentAnswer {
    Answered(String),
    Unread { why: String },
}

#[derive(Debug, Clone)]
pub struct Seen {
    pub answer: Answer,
    pub reason: Option<Reason>,
    pub trusted: Trusted,
    pub body_voice: Option<Voice>,
}

#[derive(Deserialize)]
struct RawParent {
    id: String,
    title: String,
    body: String,
    url: String,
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

impl Seen {
    pub fn from_answers(
        answer: &str,
        read_parent: impl FnOnce(&LinkedIssue) -> Result<ParentAnswer, String>,
        trusted: impl FnOnce(&[&str]) -> Result<Trusted, String>,
        association_answer: impl FnOnce(&str) -> Result<String, String>,
    ) -> Result<Seen, String> {
        let answer: Answer = parse(answer).map_err(|error| format!("{NOT_COMPLETE}: {error}"))?;
        let parent = answer.parent.read().and_then(Option::as_ref);
        let parent_answer = parent.map(read_parent).transpose()?;
        let trusted = trusted(&answer.ids())?;
        let reason = parent
            .zip(parent_answer)
            .map(|(parent, answer)| Reason::from_parent(parent, answer, &trusted));
        let body_voice = match trusted.text(&answer.id) {
            true => Some(Voice::of(
                &answer.body,
                &association_in(&association_answer(&answer.id)?)?,
            )),
            false => None,
        };
        Ok(Seen {
            answer,
            reason,
            trusted,
            body_voice,
        })
    }
}

fn association_in(answer: &str) -> Result<String, String> {
    parse::<RawAssociation>(answer)
        .map(|read| read.data.node.author_association)
        .map_err(|error| {
            format!("gh's answer does not say how the issue's author is associated with the repository: {error}")
        })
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
            Err(error) => unread(format!("{NOT_COMPLETE}: {error}")),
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
