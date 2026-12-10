use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs};
use machines::Machine;
use machines::job::State;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use tracker::{On, Stands, UnitId, Woke};

use crate::clock::{Clock, Stopwatch};
use crate::command::{HowItRan, Ran, Run};
use crate::tools::past_its_limit;
use crate::wait::Launch;
use crate::work::StepTag;
use crate::workspace::Workspace;
use crate::{Cx, Error, LANE_ACTOR, Stop};

pub const START_STEP: &str = "start";
pub const A_STARTED_JOB_RUNS_BESIDE_ITS_LANE: &str = "a started job runs in its unit's tree while its lane works on other units, so it may build in the folder kept for that lane beside the lane's next unit: give started jobs a slot where they must not run beside sessions or checks";
pub const PROGRAM_ENDED: &str = "the program that started it ended";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub name: String,
    pub job: JobId,
    pub time_limit: SignedDuration,
    pub output: PathBuf,
}

impl Started {
    pub fn on(&self) -> On {
        On::Job(self.job)
    }

    pub fn ran(&self, woke: &Woke) -> Option<Ran> {
        match woke.of(&self.on())? {
            Stands::JobEnded {
                ending,
                output,
                past_its_limit,
                ms,
            } => Some(Ran {
                name: self.name.clone(),
                how: HowItRan::of(&ending.ended, past_its_limit.is_some(), self.time_limit),
                output: output.clone(),
                ms: *ms,
                job: self.job.0,
            }),
            _ => None,
        }
    }

    pub fn has_ended(&self, woke: &Woke) -> bool {
        self.ran(woke).is_some()
    }
}

#[derive(Debug, Default)]
pub struct Watched {
    started: BTreeMap<JobId, Stopwatch>,
}

impl Cx<'_> {
    pub fn start(&mut self, workspace: &Workspace, run: Run) -> Result<Started, Stop> {
        self.step(START_STEP, &run, |cx, in_flight| {
            let job = match cx.found_by_tag(in_flight.seq)? {
                Some(job) => job,
                None => cx.launch(
                    in_flight.seq,
                    Launch {
                        command: run.command.clone(),
                        dir: &workspace.path,
                        env: cx.whose_job(),
                        memory_max: run.memory_max,
                        memory_needed: run.memory_needed,
                        slots: run.slots.clone(),
                    },
                )?,
            };
            tracing::info!(
                name: "job.started_by_program",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                run = run.name,
                job = job.id.0,
                "job.started_by_program"
            );
            Ok(Started {
                name: run.name.clone(),
                job: job.id,
                time_limit: run.time_limit,
                output: job.spec.output.clone(),
            })
        })
    }
}

struct StartedJob {
    unit: UnitId,
    attempt: u32,
    job: JobId,
    time_limit: SignedDuration,
}

fn started_jobs(store: &store::Store, of: Option<(UnitId, u32)>) -> Result<Vec<StartedJob>, Error> {
    let rows: Vec<(i64, i64, String, String, String)> = store
        .sql()
        .prepare(
            "SELECT job.id, effect.id, job.tag, job.state, effect.input FROM job
             JOIN effect ON job.tag = 't' || effect.unit || '.a' || effect.attempt || '.s' || effect.seq
             WHERE effect.kind = ?1",
        )?
        .query_map(params![START_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut found = Vec::new();
    for (id, effect, tag, state, input) in rows {
        if State::from_str(&state).is_ok_and(|state| state.is_final()) {
            continue;
        }
        let Some(step) = StepTag::parse(&tag) else {
            continue;
        };
        if of.is_some_and(|of| of != (step.unit, step.attempt)) {
            continue;
        }
        let run: Run = serde_json::from_str(&input).map_err(|_| Error::Corrupt {
            effect,
            column: "input",
            value: input.clone(),
        })?;
        found.push(StartedJob {
            unit: step.unit,
            attempt: step.attempt,
            job: JobId(id),
            time_limit: run.time_limit,
        });
    }
    Ok(found)
}

pub(crate) fn stop_started_jobs_of(
    store: &mut store::Store,
    os: &dyn os::Os,
    unit: UnitId,
    attempt: u32,
    now: Timestamp,
) -> Result<Vec<JobId>, Error> {
    let started = started_jobs(store, Some((unit, attempt)))?;
    let mut jobs = Jobs::new(store, os);
    let mut stopped = Vec::new();
    for job in started {
        let found = jobs.observe(job.job, now)?;
        if found.state.is_final() || found.state == State::Stopping {
            continue;
        }
        jobs.stop(job.job, LANE_ACTOR, PROGRAM_ENDED, now)?;
        tracing::info!(
            name: "job.stopped_with_its_program",
            unit = unit.0,
            attempt,
            job = job.job.0,
            "job.stopped_with_its_program"
        );
        stopped.push(job.job);
    }
    Ok(stopped)
}

pub(crate) fn stop_started_jobs_past_their_limit(
    store: &mut store::Store,
    os: &dyn os::Os,
    clock: &dyn Clock,
    watched: &mut Watched,
    now: Timestamp,
) -> Result<Vec<JobId>, Error> {
    let started = started_jobs(store, None)?;
    let mut jobs = Jobs::new(store, os);
    let mut stopped = Vec::new();
    let live: Vec<JobId> = started.iter().map(|job| job.job).collect();
    watched.started.retain(|id, _| live.contains(id));
    for job in started {
        let found = jobs.observe(job.job, now)?;
        if found.state.is_final() || found.state == State::Stopping {
            continue;
        }
        let ran = watched
            .started
            .entry(job.job)
            .or_insert_with(|| Stopwatch::since(clock, found.launched_at))
            .elapsed(clock);
        if ran <= job.time_limit {
            continue;
        }
        jobs.stop_past_limit(
            job.job,
            LANE_ACTOR,
            &past_its_limit(job.time_limit),
            job.time_limit,
            now,
        )?;
        tracing::info!(
            name: "job.stopped_past_its_limit",
            unit = job.unit.0,
            attempt = job.attempt,
            job = job.job.0,
            time_limit = %job.time_limit,
            "job.stopped_past_its_limit"
        );
        stopped.push(job.job);
    }
    Ok(stopped)
}
