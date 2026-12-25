use std::path::Path;

use jiff::Timestamp;

use super::kept::KeptForSession;
use super::{Event, Moment, StateDir};

const DIR: &str = "told-before-a-tool";

fn kept_of(event: &Event, state_dir: &Path) -> KeptForSession {
    let session = format!("{}.{}", event.app, event.session);
    KeptForSession::in_folder(state_dir, DIR, &session)
}

fn is_of_a_session_someone_opened(event: &Event) -> bool {
    let of_a_lane = event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some();
    !of_a_lane && !event.session.is_empty()
}

pub fn hears_of_a_call_only_after_it(event: &Event, state_dir: &StateDir) -> bool {
    matches!(event.moment, Moment::AfterTool { .. })
        && is_of_a_session_someone_opened(event)
        && state_dir
            .find()
            .is_ok_and(|state_dir| !kept_of(event, &state_dir).file.exists())
}

pub fn note_a_call_told_before_it(
    event: &Event,
    state_dir: &StateDir,
    now: Timestamp,
) -> anyhow::Result<()> {
    if !matches!(event.moment, Moment::BeforeTool(_)) || !is_of_a_session_someone_opened(event) {
        return Ok(());
    }
    let state_dir = state_dir.find()?;
    let kept = kept_of(event, &state_dir);
    if kept.file.exists() {
        return Ok(());
    }
    crate::logging::create_state_dir(&state_dir)?;
    let _locked = kept.lock()?;
    kept.write(&now, now)
}
