use std::path::Path;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use os::Process;
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::{App, Event, Moment, StateDir, is_of_a_session_wf_started};

const DIR: &str = "tools-heard";
const FILE_CLOCK_MAY_LAG: SignedDuration = SignedDuration::from_mins(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Heard {
    app: String,
    process: Option<Process>,
    last_at: Timestamp,
    ever_before_a_tool: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Whose<'a> {
    Session {
        app: App,
        session: &'a str,
        process: Option<Process>,
    },
    AnyThatMayBeOf(Process),
}

impl Whose<'_> {
    fn may_be_in(&self, heard: &Heard) -> bool {
        match self {
            Whose::Session { app, process, .. } => {
                process.is_some() && heard.process == *process && heard.app == app.to_string()
            }
            Whose::AnyThatMayBeOf(process) => {
                heard.process.is_none_or(|heard_in| heard_in == *process)
            }
        }
    }
}

fn kept_of(app: App, session: &str, state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, &format!("{app}.{session}"))
}

fn is_of_a_session_someone_opened(event: &Event) -> bool {
    let of_wfs_own = event.step.is_some() || is_of_a_session_wf_started();
    !of_wfs_own && !event.session.is_empty()
}

pub fn hears_of_a_call_only_after_it(event: &Event, state_dir: &StateDir) -> bool {
    matches!(event.moment, Moment::AfterTool { .. })
        && is_of_a_session_someone_opened(event)
        && state_dir.find().is_ok_and(|state_dir| {
            kept_of(event.app, &event.session, &state_dir)
                .read::<Option<Heard>>()
                .is_ok_and(|heard| heard.is_none_or(|heard| !heard.ever_before_a_tool))
        })
}

pub fn note(event: &Event, state_dir: &StateDir, now: Timestamp) -> anyhow::Result<()> {
    let is_before = match event.moment {
        Moment::BeforeTool(_) => true,
        Moment::AfterTool { .. } => false,
        _ => return Ok(()),
    };
    if !is_of_a_session_someone_opened(event) {
        return Ok(());
    }
    let state_dir = state_dir.find()?;
    crate::logging::create_state_dir(&state_dir)?;
    let kept = kept_of(event.app, &event.session, &state_dir);
    let _locked = kept.lock()?;
    let known = kept.read::<Option<Heard>>().unwrap_or_default();
    let heard = Heard {
        app: event.app.to_string(),
        process: event.app.session_process(),
        last_at: now,
        ever_before_a_tool: is_before || known.is_some_and(|known| known.ever_before_a_tool),
    };
    kept.write(&heard, now)
}

pub fn heard_since(state_dir: &Path, whose: Whose<'_>, since: Timestamp) -> anyhow::Result<bool> {
    if let Whose::Session { app, session, .. } = whose {
        let own = kept_of(app, session, state_dir).read::<Option<Heard>>()?;
        if own.is_some_and(|own| own.last_at >= since) {
            return Ok(true);
        }
    }
    let dir = state_dir.join(DIR);
    let files = match std::fs::read_dir(&dir) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", dir.display()));
        }
    };
    let written_since = |file: &std::fs::DirEntry| {
        let changed = file.metadata().and_then(|about| about.modified()).ok()?;
        Some(Timestamp::try_from(changed).ok()? >= since - FILE_CLOCK_MAY_LAG)
    };
    Ok(files
        .flatten()
        .filter(|file| written_since(file).unwrap_or(false))
        .filter_map(|file| serde_json::from_slice::<Heard>(&std::fs::read(file.path()).ok()?).ok())
        .any(|heard| heard.last_at >= since && whose.may_be_in(&heard)))
}
