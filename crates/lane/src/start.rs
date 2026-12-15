use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use machines::job::State;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::{On, Stands, UnitId, Woke};

use crate::clock::{Clock, Stopwatch};
use crate::command::{HowItRan, Ran, Run};
use crate::session_build::SessionBuildTag;
use crate::session_jobs::may_start_limits_of;
use crate::tools::past_its_limit;
use crate::wait::Launch;
use crate::work::{CheckRunTag, SessionJobTag, StepTag};
use crate::workspace::Workspace;
use crate::{Cx, Error, Fence, LANE_ACTOR, Stop};

pub const START_STEP: &str = "start";
pub const A_STARTED_JOB_RUNS_BESIDE_ITS_LANE: &str = "a started job runs in its unit's tree while its lane works on other units, so it may build in the folder kept for that lane beside the lane's next unit: give started jobs a slot where they must not run beside sessions or checks";
pub const PROGRAM_ENDED: &str = "the program that started it ended";
pub const STOPPED_WITH_ITS_RUN: &str = "the run of its unit stopped while it ran, so it is stopped before the work tree is kept and removed";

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
        if self.fence != Fence::Claim {
            return Err(Error::LandingStartsNoJob.into());
        }
        self.step(START_STEP, &run, |cx, in_flight| {
            let job = match cx.found_by_tag(in_flight.seq)? {
                Some(job) => job,
                None => cx.launch_within(
                    in_flight.seq,
                    Launch {
                        sandbox: None,
                        command: run.command.clone(),
                        dir: &workspace.path,
                        env: cx.whose_job(),
                        memory_max: run.memory_max,
                        memory_needed: run.memory_needed,
                        slots: run.slots.clone(),
                    },
                    Some(run.time_limit),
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

#[derive(Debug, Deserialize)]
pub(crate) struct LimitOf {
    pub(crate) time_limit: SignedDuration,
}

struct StartedJob {
    unit: UnitId,
    attempt: u32,
    job: JobId,
    time_limit: SignedDuration,
}

fn started_jobs(
    store: &store::Store,
    of: Option<(UnitId, u32)>,
    this: &os::ThisBuild,
) -> Result<Vec<StartedJob>, Error> {
    let live: Vec<(i64, String)> = store
        .sql()?
        .prepare("SELECT id, tag FROM job WHERE ended_at IS NULL AND tag IS NOT NULL ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut found = Vec::new();
    for (id, tag) in live {
        if let Some(of_session) = SessionJobTag::parse(&tag) {
            if of.is_some_and(|of| of != (of_session.unit, of_session.attempt)) {
                continue;
            }
            let Some(run) = may_start_limits_of(store.sql()?, of_session.effect, this)?
                .into_iter()
                .nth(of_session.offered)
            else {
                continue;
            };
            found.push(StartedJob {
                unit: of_session.unit,
                attempt: of_session.attempt,
                job: JobId(id),
                time_limit: run.time_limit,
            });
            continue;
        }
        let Some(step) = StepTag::parse(&tag) else {
            continue;
        };
        if of.is_some_and(|of| of != (step.unit, step.attempt)) {
            continue;
        }
        let input: Option<(i64, String, Option<String>)> = store
            .sql()?
            .query_row(
                "SELECT id, input, build FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3 AND kind = ?4",
                params![step.unit.0, step.attempt, step.seq, START_STEP],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((effect, input, began_by)) = input else {
            continue;
        };
        let Some(run) = crate::journal::read_journaled::<LimitOf>(
            effect,
            "input",
            &input,
            began_by.as_deref(),
            this,
        )?
        else {
            continue;
        };
        found.push(StartedJob {
            unit: step.unit,
            attempt: step.attempt,
            job: JobId(id),
            time_limit: run.time_limit,
        });
    }
    Ok(found)
}

pub(crate) fn stopped_unless_moved_on(stopped: Result<Job, jobs::Error>) -> Result<bool, Error> {
    match stopped {
        Ok(_) => Ok(true),
        Err(jobs::Error::Illegal(_)) => Ok(false),
        Err(other) => Err(other.into()),
    }
}

pub(crate) struct StopAndWait<'s> {
    pub store: &'s mut store::Store,
    pub os: &'s dyn os::Os,
    pub clock: &'s dyn Clock,
    pub poll: SignedDuration,
    pub stop_timeout: std::time::Duration,
    pub build: &'s os::ThisBuild,
}

impl StopAndWait<'_> {
    pub(crate) fn started_jobs_of(&mut self, unit: UnitId, attempt: u32) -> Result<(), Error> {
        let started = started_jobs(self.store, Some((unit, attempt)), self.build)?
            .into_iter()
            .map(|job| job.job)
            .collect();
        self.stop_and_wait(unit, attempt, started, PROGRAM_ENDED)
            .map(drop)
    }

    pub(crate) fn every_job_of(&mut self, unit: UnitId, attempt: u32) -> Result<(), Error> {
        let live = jobs_of_attempt(self.store, unit, attempt)?;
        let still = self.stop_and_wait(unit, attempt, live, STOPPED_WITH_ITS_RUN)?;
        if still.is_empty() {
            return Ok(());
        }
        Err(Error::StillRunning {
            jobs: still.iter().map(|job| job.0).collect(),
        })
    }

    fn stop_and_wait(
        &mut self,
        unit: UnitId,
        attempt: u32,
        live: Vec<JobId>,
        why: &str,
    ) -> Result<Vec<JobId>, Error> {
        let mut jobs = Jobs::new(self.store, self.os);
        let mut stopping = Vec::new();
        for job in live {
            let now = self.clock.now();
            let found = jobs.observe(job, now)?;
            if found.state.is_final() {
                continue;
            }
            if found.state != State::Stopping
                && stopped_unless_moved_on(jobs.stop(job, LANE_ACTOR, why, now))?
            {
                tracing::info!(
                    name: "job.stopped_with_its_program",
                    unit = unit.0,
                    attempt,
                    job = job.0,
                    why,
                    "job.stopped_with_its_program"
                );
            }
            stopping.push(job);
        }
        let limit = SignedDuration::try_from(self.stop_timeout)
            .unwrap_or(SignedDuration::MAX)
            .saturating_mul(2)
            .saturating_add(self.poll);
        let waited = Stopwatch::start(self.clock);
        loop {
            let now = self.clock.now();
            let mut left = Vec::new();
            for id in &stopping {
                if !jobs.observe(*id, now)?.state.is_final() {
                    left.push(*id);
                }
            }
            stopping = left;
            if stopping.is_empty() {
                return Ok(stopping);
            }
            if waited.elapsed(self.clock) > limit {
                tracing::warn!(
                    name: "job.still_stopping",
                    unit = unit.0,
                    attempt,
                    jobs = ?stopping,
                    "job.still_stopping"
                );
                return Ok(stopping);
            }
            self.clock.sleep(self.poll);
        }
    }
}

fn jobs_of_attempt(store: &store::Store, unit: UnitId, attempt: u32) -> Result<Vec<JobId>, Error> {
    let live: Vec<(i64, String)> = store
        .sql()?
        .prepare("SELECT id, tag FROM job WHERE ended_at IS NULL AND tag IS NOT NULL ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(live
        .into_iter()
        .filter(|(_, tag)| {
            StepTag::parse(tag)
                .map(|step| (step.unit, step.attempt))
                .or_else(|| CheckRunTag::parse(tag).map(|run| (run.unit, run.attempt)))
                .or_else(|| SessionJobTag::parse(tag).map(|job| (job.unit, job.attempt)))
                .or_else(|| SessionBuildTag::parse(tag).map(|built| (built.unit, built.attempt)))
                == Some((unit, attempt))
        })
        .map(|(id, _)| JobId(id))
        .collect())
}

pub(crate) fn stop_started_jobs_past_their_limit(
    store: &mut store::Store,
    os: &dyn os::Os,
    clock: &dyn Clock,
    watched: &mut Watched,
    this: &os::ThisBuild,
    now: Timestamp,
) -> Result<Vec<JobId>, Error> {
    let started = started_jobs(store, None, this)?;
    let live: Vec<JobId> = started.iter().map(|job| job.job).collect();
    watched.started.retain(|id, _| live.contains(id));
    let mut jobs = Jobs::new(store, os);
    let mut stopped = Vec::new();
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
        if !stopped_unless_moved_on(jobs.stop_past_limit(
            job.job,
            LANE_ACTOR,
            &past_its_limit(job.time_limit),
            job.time_limit,
            now,
        ))? {
            continue;
        }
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
