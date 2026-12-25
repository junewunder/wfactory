use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;

use super::Event;
use super::kept::KeptForSession;
use super::told::Untold;

const DIR: &str = "hook-untold";

pub fn log_once(untold: &[Untold], event: &Event, state_dir: &Path, now: Timestamp) {
    if untold.is_empty() {
        return;
    }
    if let Err(error) = log_the_new(untold, event, state_dir, now) {
        tracing::warn!(name: "hook.untold_not_kept", error = format!("{error:#}"), "hook.untold_not_kept");
    }
}

fn log_the_new(
    untold: &[Untold],
    event: &Event,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<()> {
    let moment: &str = (&event.moment).into();
    let session = format!("{}.{}", event.app, event.session);
    let kept = KeptForSession::in_folder(state_dir, DIR, &session);
    let _locked = kept.lock()?;
    let mut logged: BTreeSet<String> = kept.read().unwrap_or_default();
    let known = logged.len();
    for answered in untold {
        let answered: &str = answered.into();
        if logged.insert(format!("{answered} at {moment}")) {
            tracing::info!(name: "hook.untold", answered, "hook.untold");
        }
    }
    if logged.len() == known {
        return Ok(());
    }
    kept.write(&logged, now)
}
