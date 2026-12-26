use std::collections::BTreeSet;
use std::io::ErrorKind;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use together::Session;
use wf::hook::{Event, Moment};

use super::TELL;
use super::kept::Words;
use crate::command::SESSIONS;

pub const TELLING: &str = "telling";
const LONGEST_CALL: SignedDuration = SignedDuration::from_mins(10);
const CALL_WITH_NO_ID: &str = "call";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Telling {
    pub session: Session,
    at: Timestamp,
}

impl Telling {
    fn may_still_run(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) < LONGEST_CALL
    }
}

pub fn is_a_telling_call(event: &Event) -> bool {
    let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &event.moment else {
        return false;
    };
    event.app.shell_command(call).is_some_and(|command| {
        let words: Vec<&str> = command.split_whitespace().collect();
        words.windows(2).any(|pair| pair == [SESSIONS, TELL])
    })
}

pub fn notes_who_tells(words: &Words, event: &Event, now: Timestamp) -> anyhow::Result<()> {
    let session = Session::of(event);
    let name = |id: &Option<String>| id.clone().unwrap_or_else(|| CALL_WITH_NO_ID.to_owned());
    match &event.moment {
        Moment::BeforeTool(call) => {
            for (path, telling) in words.telling()? {
                if !telling.may_still_run(now) {
                    gone(std::fs::remove_file(path))?;
                }
            }
            words.note_telling(&Telling { session, at: now }, &name(&call.id))
        }
        Moment::AfterTool { call, .. } => gone(std::fs::remove_file(
            words.telling_path(&session, &name(&call.id)),
        )),
        _ => Ok(()),
    }
}

fn gone(removed: std::io::Result<()>) -> anyhow::Result<()> {
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed.context("cannot remove the note of a call that left word"),
    }
}

pub fn who_tells_now(words: &Words, now: Timestamp) -> anyhow::Result<BTreeSet<Session>> {
    Ok(words
        .telling()?
        .into_iter()
        .map(|(_, telling)| telling)
        .filter(|telling| telling.may_still_run(now))
        .map(|telling| telling.session)
        .collect())
}
