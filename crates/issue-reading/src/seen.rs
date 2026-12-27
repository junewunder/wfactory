use lane::{AccountRole, Trusted};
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

impl Seen {
    pub fn from_answers(
        answer: &str,
        read_parent: impl FnOnce(&LinkedIssue) -> Result<ParentAnswer, String>,
        trusted: impl FnOnce(&[&str]) -> Result<Trusted, String>,
        role: impl Fn(&str) -> Result<AccountRole, String>,
    ) -> Result<Seen, String> {
        let mut answer: Answer =
            parse(answer).map_err(|error| format!("{NOT_COMPLETE}: {error}"))?;
        let parent = answer.parent.read().and_then(Option::as_ref);
        let parent_answer = parent.map(read_parent).transpose()?;
        let trusted = trusted(&answer.ids())?;
        let reason = parent
            .zip(parent_answer)
            .map(|(parent, answer)| Reason::from_parent(parent, answer, &trusted));
        let voice =
            |text: &str, author: Option<&str>| Voice::of(text, || role(author.unwrap_or_default()));
        let body_voice = trusted
            .text(&answer.id)
            .then(|| voice(&answer.body, answer.author.as_deref()))
            .transpose()?;
        for said in &mut answer.comments {
            if trusted.comment(&said.id) {
                let comment = &mut said.comment;
                comment.voice = Some(voice(&comment.body, comment.author.as_deref())?);
            }
        }
        Ok(Seen {
            answer,
            reason,
            trusted,
            body_voice,
        })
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
