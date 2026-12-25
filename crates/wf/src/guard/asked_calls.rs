use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::asked_call::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::watched_calls::KnownAgain;
use crate::hook::kept::KeptForSession;
use crate::hook::{CallEnd, Event, Moment, StartedBy};

const DIR: &str = "guard-asked-calls";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AskedCall {
    asked: String,
    subagent: Option<String>,
    #[serde(flatten)]
    call: KnownAgain,
}

impl AskedCall {
    fn moves(
        &self,
        session: &str,
        change: Change,
        ended: Option<CallEnd>,
    ) -> Result<(), machines::Illegal> {
        let from = State::INITIAL;
        let to = machines::step(from, change)?;
        let ended: Option<&str> = ended.map(Into::into);
        tracing::info!(name: "guard.asked_call", machine = State::NAME, asked = self.asked, session, from = %from, event = %change, to = %to, ended, "guard.asked_call");
        Ok(())
    }

    fn cannot_run_after(&self, event: &Event) -> bool {
        match event.moment {
            Moment::SessionStarts(StartedBy::New | StartedBy::Resumed) | Moment::SessionEnds => {
                true
            }
            Moment::Stops { .. } | Moment::PromptSent { .. } => self.subagent == event.subagent,
            Moment::SessionStarts(StartedBy::Compacted)
            | Moment::BeforeTool(_)
            | Moment::AfterTool { .. } => false,
        }
    }
}

fn kept_for(state_dir: &Path, session: &str) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, session)
}

pub fn has_any(state_dir: &Path, session: &str) -> bool {
    kept_for(state_dir, session).file.exists()
}

pub fn begins(asked: &str, event: &Event, state_dir: &Path, now: Timestamp) {
    or_logged(begins_under_the_lock(asked, event, state_dir, now));
}

pub fn settles(event: &Event, state_dir: &Path, now: Timestamp) {
    or_logged(settles_under_the_lock(event, state_dir, now));
}

fn or_logged(kept: anyhow::Result<()>) {
    if let Err(error) = kept {
        tracing::warn!(name: "guard.asked_call_not_kept", error = format!("{error:#}"), "guard.asked_call_not_kept");
    }
}

fn begins_under_the_lock(
    asked: &str,
    event: &Event,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<()> {
    let Moment::BeforeTool(call) = &event.moment else {
        return Ok(());
    };
    let kept = kept_for(state_dir, &event.session);
    let _lock = kept.lock()?;
    let mut waiting: Vec<AskedCall> = kept.read().unwrap_or_default();
    waiting.push(AskedCall {
        asked: asked.to_owned(),
        subagent: event.subagent.clone(),
        call: KnownAgain::of(event, call),
    });
    kept.write(&waiting, now)
}

fn settles_under_the_lock(event: &Event, state_dir: &Path, now: Timestamp) -> anyhow::Result<()> {
    let kept = kept_for(state_dir, &event.session);
    let _lock = kept.lock()?;
    let mut waiting: Vec<AskedCall> = kept.read()?;
    let before = waiting.len();
    if let Moment::AfterTool { call, ended } = &event.moment {
        let ending = KnownAgain::of(event, call);
        if let Some(at) = waiting.iter().position(|asked| asked.call.is(&ending)) {
            let end = event.app.how_it_ended(call, ended);
            let ran = waiting.remove(at);
            ran.moves(&event.session, Change::CallEnds, Some(end))?;
        }
    }
    for asked in waiting.extract_if(.., |asked| asked.cannot_run_after(event)) {
        asked.moves(&event.session, Change::TurnEnds, None)?;
    }
    if waiting.len() == before {
        Ok(())
    } else if waiting.is_empty() {
        kept.remove(now)
    } else {
        kept.write(&waiting, now)
    }
}
