use std::path::Path;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::{Event, Moment};

const DIR: &str = "stops";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopHeldAgain {
    Yes,
    No,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StopsInARow {
    stops: u32,
}

pub fn counted(event: &Event, at_most: u32, state_dir: &Path, now: Timestamp) -> StopHeldAgain {
    let Moment::Stops { held_before, .. } = event.moment else {
        return StopHeldAgain::No;
    };
    if at_most <= 1 || event.session.is_empty() {
        return StopHeldAgain::No;
    }
    match count(event, held_before, state_dir, now) {
        Ok(stops) if held_before && stops <= at_most => StopHeldAgain::Yes,
        Ok(_) => StopHeldAgain::No,
        Err(error) => {
            tracing::warn!(name: "hook.stops_not_counted", error = format!("{error:#}"), "hook.stops_not_counted");
            StopHeldAgain::No
        }
    }
}

fn count(
    event: &Event,
    held_before: bool,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<u32> {
    let who = match &event.subagent {
        Some(subagent) => format!("{}-{subagent}", event.session),
        None => event.session.clone(),
    };
    let kept = KeptForSession::in_folder(state_dir, DIR, &who);
    let _locked = kept.lock()?;
    let before: StopsInARow = kept.read()?;
    let stops = if held_before {
        before.stops.saturating_add(1)
    } else {
        1
    };
    kept.write(&StopsInARow { stops }, now)?;
    Ok(stops)
}
