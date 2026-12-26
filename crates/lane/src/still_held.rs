use std::path::PathBuf;

use jiff::Timestamp;
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use machines::job::State;
use machines::unit;
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::{Claim, On, Tracker, UnitId};

use crate::Error;
use crate::command::{HowItRan, Ran, Run};
use crate::files_copy::FilesCopy;
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::session::SESSION_STEP;
use crate::session_jobs::{ran_in_words, run_as_recorded, why_stopped};
use crate::tools::{RESTARTED, ended_job};
use crate::wait::run_ms;
use crate::work::{CheckRunTag, SessionJobTag};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowedWith {
    Job,
    RunOwnersCheck,
    RunOwnersCheckOnATarget,
    RunUnitsCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillRuns {
    pub name: String,
    pub job: JobId,
    pub since: Timestamp,
    pub followed_with: FollowedWith,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HasEnded {
    pub job: JobId,
    pub how: String,
    pub is_shown_by_job_tool: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftWaiting {
    pub unit: UnitId,
    pub title: String,
    pub name: String,
    pub job: JobId,
    pub still_runs_since: Option<Timestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsOfSession {
    pub left_waiting: Vec<LeftWaiting>,
    pub running: Vec<StillRuns>,
    pub ended: Vec<HasEnded>,
}

struct Started {
    job: Job,
    run: Run,
    followed_with: FollowedWith,
    dir: PathBuf,
    is_shown_by_job_tool: bool,
}

impl OwnerScope {
    pub fn jobs_of_session(
        &self,
        store: &mut Store,
        os: &dyn os::Os,
        held: Option<&Claim>,
        was_told: impl Fn(&Job) -> bool,
        now: Timestamp,
    ) -> Result<JobsOfSession, Error> {
        self.jobs_of_session_asking_when(store, (os, || true), held, was_told, now)
    }

    pub fn jobs_of_session_asking_when(
        &self,
        store: &mut Store,
        (os, mut may_ask): (&dyn os::Os, impl FnMut() -> bool),
        held: Option<&Claim>,
        was_told: impl Fn(&Job) -> bool,
        now: Timestamp,
    ) -> Result<JobsOfSession, Error> {
        let mut as_it_stands = |store: &mut Store, job: Job| {
            if job.state.is_final() || !may_ask() {
                return Ok(job);
            }
            Jobs::new(store, os).observe(job.id, now)
        };
        let mut started = self.started_in_any_state(store.sql()?)?;
        if let Some(held) = held {
            started.extend(started_for_the_prompt_of(store, held)?);
        }
        let mut found = JobsOfSession::default();
        for Started {
            job,
            run,
            followed_with,
            dir,
            is_shown_by_job_tool,
        } in started
        {
            let job = as_it_stands(store, job)?;
            if OwnerScope::live(&job) {
                found.running.push(StillRuns {
                    name: run.name,
                    job: job.id,
                    since: job.launched_at,
                    followed_with,
                    dir,
                });
            } else if !was_told(&job) {
                let ended = has_ended(store, &run, &job, is_shown_by_job_tool)?;
                found.ended.extend(ended);
            }
        }
        if let Some(holder) = &self.holder {
            for (unit, job) in left_waiting_by(store, holder, now)? {
                let job = jobs::load_job(store.sql()?, job)?;
                let job = as_it_stands(store, job)?;
                let run = run_as_recorded(store.sql()?, &job)?;
                if !was_told(&job) {
                    found.ended.extend(has_ended(store, &run, &job, false)?);
                }
                found.left_waiting.push(LeftWaiting {
                    unit: unit.id,
                    title: unit.title,
                    name: run.name,
                    job: job.id,
                    still_runs_since: (!job.state.is_final()).then_some(job.launched_at),
                });
            }
        }
        found.ended.sort_by_key(|ended| ended.job);
        Ok(found)
    }

    fn started_in_any_state(&self, sql: &Connection) -> Result<Vec<Started>, Error> {
        let mut started = Vec::new();
        let waits = self.own_waits(sql)?;
        for job in jobs::jobs_tagged_from(sql, OwnerJobTag::PREFIX)? {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            if !(self.started_with(&tag) || waits.hold(job.id))
                || FilesCopy::of_an_owner_is_worked_by(&job)
            {
                continue;
            }
            let (run, followed_with) = match self.offer_of(&tag, &job) {
                Some((offered, run)) if self.offers_a_check_at(offered) => {
                    let is_whole = self
                        .may_run
                        .get(offered - self.offer_of_check(0))
                        .is_none_or(|check| check.run.command == job.spec.command);
                    let followed_with = match is_whole {
                        true => FollowedWith::RunOwnersCheck,
                        false => FollowedWith::RunOwnersCheckOnATarget,
                    };
                    (run, followed_with)
                }
                Some((_, run)) => (run, FollowedWith::Job),
                None => (run_as_recorded(sql, &job)?, FollowedWith::Job),
            };
            let run = Run {
                time_limit: tag.time_limit(),
                ..run
            };
            let is_shown_by_job_tool = match tag.of_checkout_as {
                Some(_) => self.has_as_the_checkouts(&tag, &job),
                None => self.is_ours(&tag.server) || waits.began_by(self, job.id),
            };
            started.extend(waits.places(&tag, &job).into_iter().map(|placed| Started {
                run: run.clone(),
                job: job.clone(),
                followed_with,
                dir: placed.checkout,
                is_shown_by_job_tool,
            }));
        }
        Ok(started)
    }
}

fn left_waiting_by(
    store: &mut Store,
    holder: &str,
    now: Timestamp,
) -> Result<Vec<(tracker::Unit, JobId)>, Error> {
    let tracker = Tracker::new(store);
    let mut left = Vec::new();
    for waiting in tracker.waits(now)? {
        let (unit, transitions) = tracker.show(waiting.unit)?;
        let left_by = transitions
            .into_iter()
            .rfind(|transition| transition.event == unit::Event::Suspend)
            .map(|transition| transition.actor);
        if left_by.as_deref() != Some(holder) {
            continue;
        }
        left.extend(waiting.things.iter().filter_map(|thing| match thing.on {
            On::Job(job) => Some((unit.clone(), job)),
            _ => None,
        }));
    }
    let mut started = Vec::new();
    for (unit, job) in left {
        let prefix = SessionJobTag::of_attempt(unit.id, unit.attempt);
        let by_its_session = jobs::jobs_tagged_from(store.sql()?, &prefix)?
            .iter()
            .any(|tagged| {
                tagged.id == job
                    && tagged
                        .tag
                        .as_deref()
                        .and_then(SessionJobTag::parse)
                        .is_some()
            });
        if by_its_session {
            started.push((unit, job));
        }
    }
    Ok(started)
}

fn has_ended(
    store: &Store,
    run: &Run,
    job: &Job,
    is_shown_by_job_tool: bool,
) -> Result<Option<HasEnded>, Error> {
    if !job.state.is_final() {
        return Ok(None);
    }
    Ok(how_it_ended(store, run, job)?.map(|how| HasEnded {
        job: job.id,
        how,
        is_shown_by_job_tool,
    }))
}

fn started_for_the_prompt_of(store: &Store, held: &Claim) -> Result<Vec<Started>, Error> {
    let sql = store.sql()?;
    let (unit, attempt) = (held.unit.id, held.attempt);
    let prompt: Option<(i64, String)> = sql
        .query_row(
            "SELECT id, input FROM effect WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND result IS NULL ORDER BY seq DESC LIMIT 1",
            params![unit.0, attempt, SESSION_STEP],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((effect, input)) = prompt else {
        return Ok(Vec::new());
    };
    let mut started = Vec::new();
    for job in jobs::jobs_tagged_from(sql, &SessionJobTag::of_session(unit, attempt, effect))? {
        started.push(Started {
            run: run_as_recorded(sql, &job)?,
            dir: job.spec.dir.clone(),
            job,
            followed_with: FollowedWith::Job,
            is_shown_by_job_tool: true,
        });
    }
    for job in jobs::jobs_tagged_from(sql, &CheckRunTag::of_session(unit, attempt, effect))? {
        started.push(Started {
            run: check_as_recorded(sql, &input, &job)?,
            dir: job.spec.dir.clone(),
            job,
            followed_with: FollowedWith::RunUnitsCheck,
            is_shown_by_job_tool: false,
        });
    }
    Ok(started)
}

fn check_as_recorded(sql: &Connection, input: &str, job: &Job) -> Result<Run, Error> {
    #[derive(serde::Deserialize)]
    struct Named {
        name: String,
    }
    #[derive(serde::Deserialize)]
    struct MayRun {
        may_run: Vec<Named>,
    }
    let run = run_as_recorded(sql, job)?;
    let name = job
        .tag
        .as_deref()
        .and_then(CheckRunTag::parse)
        .zip(serde_json::from_str::<MayRun>(input).ok())
        .and_then(|(tag, asked)| asked.may_run.into_iter().nth(tag.check))
        .map(|check| check.name);
    Ok(match name {
        Some(name) => Run { name, ..run },
        None => run,
    })
}

fn how_it_ended(store: &Store, run: &Run, job: &Job) -> Result<Option<String>, Error> {
    if job.state == State::Lost && jobs::never_started(store.sql()?, job.id)? {
        return Ok(None);
    }
    if let Some(why) = why_stopped(store, job)? {
        return Ok((why != RESTARTED).then(|| {
            format!(
                "the job {} (job {}) was stopped: {why}. Its output is in {}.",
                run.name,
                job.id,
                job.spec.output.display()
            )
        }));
    }
    let (ending, stopped_past_limit) = ended_job(job, store)?;
    Ok(Some(ran_in_words(&Ran {
        name: run.name.clone(),
        how: HowItRan::of(&ending.ended, stopped_past_limit, run.time_limit),
        output: job.spec.output.clone(),
        ms: run_ms(job),
        job: job.id.0,
    })))
}
