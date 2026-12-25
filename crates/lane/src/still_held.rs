use jiff::Timestamp;
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use machines::job::State;
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::Claim;

use crate::Error;
use crate::command::{HowItRan, Ran, Run};
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::session::SESSION_STEP;
use crate::session_jobs::{ran_in_words, run_as_recorded, why_stopped};
use crate::tools::{RESTARTED, ended_job};
use crate::wait::run_ms;
use crate::work::{CheckRunTag, SessionJobTag};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowedWith {
    Job,
    RunCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillRuns {
    pub name: String,
    pub job: JobId,
    pub since: Timestamp,
    pub followed_with: FollowedWith,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HasEnded {
    pub job: JobId,
    pub how: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsOfSession {
    pub running: Vec<StillRuns>,
    pub ended: Vec<HasEnded>,
}

struct Started {
    job: Job,
    run: Run,
    followed_with: FollowedWith,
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
        let mut started = self.started_in_any_state(store)?;
        if let Some(held) = held {
            started.extend(started_for_the_prompt_of(store, held)?);
        }
        let mut found = JobsOfSession::default();
        for Started {
            job,
            run,
            followed_with,
        } in started
        {
            let job = match job.state.is_final() {
                true => job,
                false => Jobs::new(store, os).observe(job.id, now)?,
            };
            if OwnerScope::live(&job) {
                found.running.push(StillRuns {
                    name: run.name,
                    job: job.id,
                    since: job.launched_at,
                    followed_with,
                });
            } else if job.state.is_final()
                && !was_told(&job)
                && let Some(how) = how_it_ended(store, &run, &job)?
            {
                found.ended.push(HasEnded { job: job.id, how });
            }
        }
        found.ended.sort_by_key(|ended| ended.job);
        Ok(found)
    }

    fn started_in_any_state(&self, store: &Store) -> Result<Vec<Started>, Error> {
        let mut started = Vec::new();
        for job in jobs::jobs_tagged_from(store.sql()?, OwnerJobTag::PREFIX)? {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            let by_its_server =
                tag.server == self.server || self.took_over_from.contains(&tag.server);
            let by_its_holder = self.holder.is_some() && tag.holder == self.holder;
            if !(by_its_server || by_its_holder) {
                continue;
            }
            let run = match self.offer_of(&tag, &job) {
                Some((_, run)) => run,
                None if tag.offered >= self.offer_of_copies() => continue,
                None => run_as_recorded(store.sql()?, &job)?,
            };
            started.push(Started {
                run: Run {
                    time_limit: tag.time_limit(),
                    ..run
                },
                job,
                followed_with: FollowedWith::Job,
            });
        }
        Ok(started)
    }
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
            job,
            followed_with: FollowedWith::Job,
        });
    }
    for job in jobs::jobs_tagged_from(sql, &CheckRunTag::of_session(unit, attempt, effect))? {
        started.push(Started {
            run: check_as_recorded(sql, &input, &job)?,
            job,
            followed_with: FollowedWith::RunCheck,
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
