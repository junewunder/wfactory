use std::collections::BTreeMap;

use jiff::Timestamp;
use jobs::{Job, Jobs};
use machines::Machine;
use machines::job::State;
use os::{Observed, Os};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use store::Store;
use strum::IntoEnumIterator;
use tracker::{ModelAndEffort, NextDiffers, StartedAt, UnitId};

use crate::Error;
use crate::preview::RefusesEveryChange;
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
    pub runs_at: Option<RunsAt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunsAt {
    pub worker: String,
    pub provider: String,
    #[serde(flatten)]
    pub at: ModelAndEffort,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<NextDiffers>,
}

impl RunsAt {
    pub(crate) fn as_it_started(started: StartedAt) -> RunsAt {
        RunsAt {
            worker: started.worker,
            provider: started.provider,
            at: started.at,
            next: None,
        }
    }

    pub(crate) fn of(
        conn: &Connection,
        unit: UnitId,
        effect: i64,
    ) -> Result<Option<RunsAt>, Error> {
        let Some(started) = tracker::started_at(conn, effect)? else {
            return Ok(None);
        };
        let next = started.next_differs(conn, unit)?;
        Ok(Some(RunsAt {
            next,
            ..RunsAt::as_it_started(started)
        }))
    }
}

fn worker_asked_for(kind: &str, input: &str) -> Option<WorkerChoice> {
    match kind {
        SESSION_STEP => serde_json::from_str::<Ask>(input)
            .ok()
            .map(|ask| ask.choice()),
        _ => serde_json::from_str::<ReviewStep>(input)
            .ok()
            .map(|step| step.choice()),
    }
}

pub(crate) fn worker_given(
    conn: &Connection,
    effect: i64,
    kind: &str,
    input: &str,
) -> Result<Option<WorkerChoice>, Error> {
    let set = tracker::started_with(conn, effect)?;
    let set = set.use_worker().map(|setting| setting.value.shown());
    Ok(worker_asked_for(kind, input).map(|asked| match &set {
        Some(worker) => asked.given_to(worker),
        None => asked,
    }))
}

struct LiveStep {
    effect: i64,
    tag: StepTag,
    kind: String,
    input: String,
    job: Job,
}

fn live_steps(store: &mut Store, os: &dyn Os) -> Result<Vec<LiveStep>, Error> {
    let mut live = Vec::new();
    for state in State::iter().filter(|state| !state.is_final()) {
        live.extend(Jobs::new(store, os).list(Some(state))?);
    }
    live.sort_by_key(|job| job.id);
    let mut steps = Vec::new();
    for job in live {
        let Some(tag) = job.tag.as_deref().and_then(StepTag::parse) else {
            continue;
        };
        let step: Option<(i64, String, String)> = store
            .sql()?
            .query_row(
                "SELECT id, kind, input FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq = ?3 AND kind IN (?4, ?5)",
                params![tag.unit.0, tag.attempt, tag.seq, SESSION_STEP, REVIEW_STEP],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((effect, kind, input)) = step {
            steps.push(LiveStep {
                effect,
                tag,
                kind,
                input,
                job,
            });
        }
    }
    Ok(steps)
}

pub(crate) fn session_jobs_as_recorded(
    store: &mut Store,
) -> Result<BTreeMap<(UnitId, u32), Job>, Error> {
    Ok(live_steps(store, &RefusesEveryChange)?
        .into_iter()
        .map(|step| ((step.tag.unit, step.tag.attempt), step.job))
        .collect())
}

pub fn sessions_in_flight(
    store: &mut Store,
    os: &dyn Os,
    now: Timestamp,
) -> Result<Vec<SessionInFlight>, Error> {
    let mut found = Vec::new();
    for step in live_steps(store, os)? {
        let job = Jobs::new(store, os).observe(step.job.id, now)?;
        if job.state.is_final() {
            continue;
        }
        found.push(SessionInFlight {
            unit: step.tag.unit,
            attempt: step.tag.attempt,
            worker: worker_given(store.sql()?, step.effect, &step.kind, &step.input)?,
            runs_at: RunsAt::of(store.sql()?, step.tag.unit, step.effect)?,
            step: step.kind,
            job,
        });
    }
    Ok(found)
}

pub fn count_sessions_running(store: &mut Store, os: &dyn Os) -> Result<usize, Error> {
    let recorded = live_steps(store, os)?;
    Ok(recorded
        .iter()
        .filter(|step| {
            !matches!(
                step.job.observed_by(os),
                Observed::Absent
                    | Observed::NotStarted
                    | Observed::Ended(_)
                    | Observed::Lost { .. }
            )
        })
        .count())
}
