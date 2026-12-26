use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use together::Session;
use wf::hook::{Call, Event, Moment};

use super::TELL;
use super::kept::Words;
use crate::command::SESSIONS;

pub const TELLING: &str = "telling";
const LONGEST_CALL: SignedDuration = SignedDuration::from_mins(10);
const CALL_WITH_NO_ID: &str = "call";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Telling {
    pub session: Session,
    subagent: Option<String>,
    receivers: Vec<Receiver>,
    at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Receiver {
    Named(String),
    KnownOnlyToTheShell,
}

impl Receiver {
    fn of(word: Option<&&str>) -> Receiver {
        let is_of_an_id = |letter: char| letter.is_alphanumeric() || "-_.:".contains(letter);
        word.map(|word| word.trim_matches(['"', '\'']))
            .filter(|word| !word.is_empty() && !word.starts_with('-'))
            .filter(|word| word.chars().all(is_of_an_id))
            .map_or(Receiver::KnownOnlyToTheShell, |word| {
                Receiver::Named(word.to_owned())
            })
    }

    fn may_be(&self, session: &str) -> bool {
        match self {
            Receiver::Named(named) => named == session,
            Receiver::KnownOnlyToTheShell => true,
        }
    }
}

impl Telling {
    fn may_still_run(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) < LONGEST_CALL
    }
}

fn receivers_in(command: &str) -> Vec<Receiver> {
    let words: Vec<&str> = command.split_whitespace().collect();
    (0..words.len())
        .filter(|at| words[*at..].starts_with(&[SESSIONS, TELL]))
        .map(|at| Receiver::of(words.get(at + 2)))
        .collect()
}

fn receivers_of(event: &Event, call: &Call) -> Vec<Receiver> {
    event
        .app
        .shell_command(call)
        .map_or_else(Vec::new, receivers_in)
}

pub fn is_a_telling_call(event: &Event) -> bool {
    match &event.moment {
        Moment::BeforeTool(call) | Moment::AfterTool { call, .. } => {
            !receivers_of(event, call).is_empty()
        }
        _ => false,
    }
}

fn name_of(call: &Call) -> &str {
    call.id.as_deref().unwrap_or(CALL_WITH_NO_ID)
}

fn noted_calls_ended_by(words: &Words, event: &Event) -> anyhow::Result<Vec<PathBuf>> {
    let session = Session::of(event);
    let mut noted = words.telling()?;
    noted.retain(|(_, telling)| {
        telling.session == session && event.ends_every_call_of(telling.subagent.as_deref())
    });
    Ok(noted.into_iter().map(|(path, _)| path).collect())
}

pub fn ends_a_noted_call(words: &Words, event: &Event) -> bool {
    noted_calls_ended_by(words, event).is_ok_and(|noted| !noted.is_empty())
}

pub fn notes_who_tells(words: &Words, event: &Event, now: Timestamp) -> anyhow::Result<()> {
    match &event.moment {
        Moment::BeforeTool(call) => {
            let receivers = receivers_of(event, call);
            if receivers.is_empty() {
                return Ok(());
            }
            for (path, telling) in words.telling()? {
                if !telling.may_still_run(now) {
                    gone(std::fs::remove_file(path))?;
                }
            }
            let telling = Telling {
                session: Session::of(event),
                subagent: event.subagent.clone(),
                receivers,
                at: now,
            };
            words.note_telling(&telling, name_of(call))
        }
        Moment::AfterTool { .. } => drops_the_note_of_its_call(words, event),
        _ => noted_calls_ended_by(words, event)?
            .into_iter()
            .try_for_each(|path| gone(std::fs::remove_file(path))),
    }
}

pub fn drops_the_note_of_its_call(words: &Words, event: &Event) -> anyhow::Result<()> {
    match &event.moment {
        Moment::BeforeTool(call) | Moment::AfterTool { call, .. } if is_a_telling_call(event) => {
            let path = words.telling_path(&Session::of(event), name_of(call));
            gone(std::fs::remove_file(path))
        }
        _ => Ok(()),
    }
}

fn gone(removed: std::io::Result<()>) -> anyhow::Result<()> {
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed.context("cannot remove the note of a call that left word"),
    }
}

pub fn who_tells_now(
    words: &Words,
    receiver: &str,
    now: Timestamp,
) -> anyhow::Result<BTreeSet<Session>> {
    Ok(words
        .telling()?
        .into_iter()
        .map(|(_, telling)| telling)
        .filter(|telling| telling.may_still_run(now))
        .filter(|telling| telling.receivers.iter().any(|it| it.may_be(receiver)))
        .map(|telling| telling.session)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::receivers_in;

    #[test]
    fn a_call_is_taken_to_leave_word_only_for_whom_its_command_can_name() {
        let may_tell_two = |command: &str| receivers_in(command).iter().any(|it| it.may_be("two"));
        for command in [
            "wf sessions tell two 'some text'",
            "cd here && wf sessions tell \"two\" text",
            "wf sessions tell one a; wf sessions tell two b",
            "wf sessions tell $ID text",
            "wf sessions tell --json two text",
            "wf sessions tell \\\n two text",
        ] {
            assert!(may_tell_two(command), "{command}");
        }
        for command in ["rg \"foo sessions tell bar\"", "wf sessions list two"] {
            assert!(!may_tell_two(command), "{command}");
        }
    }
}
