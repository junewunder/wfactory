use std::path::Path;

use jiff::Timestamp;
use jobs::{OutputsCut, OutputsKept};
use store::Store;
use tracker::Tracker;

use crate::work::{attempt_of_job, step_may_come_back};
use crate::{Error, JOBS_DIR};

pub fn cut_old_outputs(
    store: &mut Store,
    state_dir: &Path,
    kept: &OutputsKept,
    now: Timestamp,
) -> Result<OutputsCut, Error> {
    let units = Tracker::new(store).list(None)?;
    let waited_for = tracker::jobs_waited_for(store.sql()?)?;
    Ok(jobs::cut_old_outputs(
        store.sql()?,
        &state_dir.join(JOBS_DIR),
        kept,
        |id, tag| {
            waited_for.contains(&id)
                || tag
                    .and_then(attempt_of_job)
                    .is_some_and(|(unit, attempt)| step_may_come_back(&units, unit, attempt))
        },
        now,
    )?)
}
