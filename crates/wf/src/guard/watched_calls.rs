use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::hook::kept::KeptForSession;
use crate::hook::{Call, CallEnd, Event, Moment};

const DIR: &str = "guard-watched-calls";
const MAY_END_WITHIN: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Running {
    watched: String,
    #[serde(flatten)]
    call: KnownAgain,
    since: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownAgain {
    id: Option<String>,
    call: String,
}

impl KnownAgain {
    pub fn of(event: &Event, call: &Call) -> KnownAgain {
        KnownAgain {
            id: call.id.clone(),
            call: super::refusals::digest_of(event.app.what_makes_it_the_same_call(call)),
        }
    }

    pub fn is(&self, ended: &KnownAgain) -> bool {
        match (&self.id, &ended.id) {
            (Some(began), Some(ended)) => began == ended,
            _ => self.call == ended.call,
        }
    }
}

fn kept_for(state_dir: &Path, session: &str) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, session)
}

pub fn has_any(state_dir: &Path, session: &str) -> bool {
    kept_for(state_dir, session).file.exists()
}

pub fn begins(watched: &str, event: &Event, state_dir: &Path, now: Timestamp) {
    if let Err(error) = begins_under_the_lock(watched, event, state_dir, now) {
        tracing::warn!(name: "guard.watched_call_not_kept", error = format!("{error:#}"), "guard.watched_call_not_kept");
    }
}

fn begins_under_the_lock(
    watched: &str,
    event: &Event,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<()> {
    let Moment::BeforeTool(call) = &event.moment else {
        return Ok(());
    };
    let kept = kept_for(state_dir, &event.session);
    let _lock = kept.lock()?;
    let mut running: Vec<Running> = kept.read().unwrap_or_default();
    running.retain(|running| now.duration_since(running.since) < MAY_END_WITHIN);
    running.push(Running {
        watched: watched.to_owned(),
        call: KnownAgain::of(event, call),
        since: now,
    });
    kept.write(&running, now)
}

pub fn ends(event: &Event, state_dir: &Path, now: Timestamp) {
    match ended_under_the_lock(event, state_dir, now) {
        Ok(Some((watched, end))) => {
            log_end(&watched, event, end);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(name: "guard.watched_call_not_kept", error = format!("{error:#}"), "guard.watched_call_not_kept");
        }
    }
}

pub fn ended_already(watched: &str, event: &Event) {
    if let Moment::AfterTool { call, ended } = &event.moment {
        log_end(watched, event, event.app.how_it_ended(call, ended));
    }
}

fn log_end(watched: &str, event: &Event, end: CallEnd) {
    let ended: &str = end.into();
    tracing::info!(name: "guard.watched_call_ended", watched, session = event.session, ended, "guard.watched_call_ended");
}

fn ended_under_the_lock(
    event: &Event,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<Option<(String, CallEnd)>> {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return Ok(None);
    };
    let kept = kept_for(state_dir, &event.session);
    let _lock = kept.lock()?;
    let mut running: Vec<Running> = kept.read()?;
    let ending = KnownAgain::of(event, call);
    let Some(at) = running.iter().position(|running| running.call.is(&ending)) else {
        return Ok(None);
    };
    let Running { watched, .. } = running.remove(at);
    if running.is_empty() {
        kept.remove(now)?;
    } else {
        kept.write(&running, now)?;
    }
    Ok(Some((watched, event.app.how_it_ended(call, ended))))
}

#[cfg(test)]
mod tests;
