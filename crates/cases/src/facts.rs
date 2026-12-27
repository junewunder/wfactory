use std::fmt;

use rusqlite::Connection;
use serde::Serialize;

use crate::journal::{self, Decision, Evidence};
use crate::manifest::{Manifest, Past};
use crate::owner_choice::{ChoiceKind, OwnerChoice};
use crate::{Linked, Listed};

#[derive(Serialize)]
#[serde(tag = "answer", content = "reason", rename_all = "lowercase")]
pub(crate) enum Fact<Reason = &'static str> {
    Yes(Reason),
    No(Reason),
    Unknown(Reason),
}

impl<Reason: fmt::Display> fmt::Display for Fact<Reason> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Yes(why) => write!(f, "yes ({why})"),
            Fact::No(why) => write!(f, "no ({why})"),
            Fact::Unknown(why) => write!(f, "unknown ({why})"),
        }
    }
}

pub(crate) fn sealed_check(manifest: &Manifest) -> Fact {
    if manifest.sealed_check.is_some() {
        Fact::Yes("in manifest")
    } else {
        Fact::No("absent from manifest")
    }
}

pub(crate) fn marked(choice: Option<&OwnerChoice>) -> Fact {
    match choice.map(|choice| choice.kind) {
        Some(ChoiceKind::Unresolved) => Fact::Yes("unresolved choice marked in manifest"),
        Some(ChoiceKind::Answered) => Fact::Yes("answered choice marked in manifest"),
        Some(ChoiceKind::Delegated) => Fact::No("delegated choice marked in manifest"),
        None => Fact::Unknown("no past attempt"),
    }
}

pub(crate) fn historical(conn: Option<&Connection>, past: &Past) -> (Fact, Option<String>) {
    let Some(conn) = conn else {
        return (Fact::Unknown("journal unavailable"), None);
    };
    let Ok(Evidence { issue, decision }) = journal::evidence(conn, past) else {
        return (Fact::Unknown("attempt unavailable in journal"), None);
    };
    let decision = match decision {
        Decision::Asked => Fact::Yes("a session asked the operator"),
        Decision::Needs => Fact::Yes("a session ended with needs"),
        Decision::Neither => Fact::No("no session asked or ended with needs"),
        Decision::Unknown => Fact::Unknown("session records incomplete"),
    };
    (decision, issue)
}

pub(crate) fn prerequisites(linked: Option<Linked>) -> Fact<String> {
    let Some(linked) = linked else {
        return Fact::Unknown("list unavailable".into());
    };
    let left_out = linked.linked_issues_left_out;
    let reason = |list: &str| match left_out {
        Some(0) => list.to_owned(),
        Some(1) => format!("{list}, 1 linked issue left out may be a prerequisite"),
        Some(count) => format!("{list}, {count} linked issues left out may include prerequisites"),
        None => format!("{list}, unknown how many linked issues were left out"),
    };
    match linked.prerequisites {
        Listed::Complete(all) if all.is_empty() => match left_out {
            Some(0) => Fact::No("complete, empty".into()),
            _ => Fact::Unknown(reason("complete, empty")),
        },
        Listed::Complete(_) => Fact::Yes(reason("complete")),
        Listed::Incomplete { .. } => Fact::Yes(reason("incomplete")),
        Listed::Unavailable(_) => Fact::Unknown(reason("list unavailable")),
    }
}
