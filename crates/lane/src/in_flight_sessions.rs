use jiff::Timestamp;
use jobs::{Job, Jobs};
use machines::Machine;
use machines::job::State;
use os::Os;
use rusqlite::{OptionalExtension, params};
use store::Store;
use strum::IntoEnumIterator;
use tracker::UnitId;

use crate::Error;
use crate::review::{REVIEW_STEP, ReviewStep};
use crate::session::{Ask, SESSION_STEP, WorkerChoice};
use crate::work::StepTag;

#[derive(Debug, Clone)]
pub struct SessionInFlight {
    pub unit: UnitId,
    pub attempt: u32,
    pub step: String,
    pub job: Job,
    pub worker: Option<WorkerChoice>,
}

pub(crate) fn worker_asked_for(kind: &str, input: &str) -> Option<WorkerChoice> {
    match kind {
        SESSION_STEP => serde_json::from_str::<Ask>(input)
            .ok()
            .map(|ask| ask.choice()),
        _ => serde_json::from_str::<ReviewStep>(input)
            .ok()
            .map(|step| step.choice()),
    }
}

pub fn sessions_in_flight(
    store: &mut Store,
    os: &dyn Os,
    now: Timestamp,
) -> Result<Vec<SessionInFlight>, Error> {
    let mut live = Vec::new();
    for state in State::iter().filter(|state| !state.is_final()) {
        live.extend(Jobs::new(store, os).list(Some(state))?);
    }
    live.sort_by_key(|job| job.id);
    let mut found = Vec::new();
    for job in live {
        let Some(tag) = job.tag.as_deref().and_then(StepTag::parse) else {
            continue;
        };
        let step: Option<(String, String)> = store
            .sql()?
            .query_row(
                "SELECT kind, input FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq = ?3 AND kind IN (?4, ?5)",
                params![tag.unit.0, tag.attempt, tag.seq, SESSION_STEP, REVIEW_STEP],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((step, input)) = step else {
            continue;
        };
        let job = Jobs::new(store, os).observe(job.id, now)?;
        if job.state.is_final() {
            continue;
        }
        found.push(SessionInFlight {
            unit: tag.unit,
            attempt: tag.attempt,
            worker: worker_asked_for(&step, &input),
            step,
            job,
        });
    }
    Ok(found)
}
