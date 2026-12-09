use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use jobs::{Job, JobId, Jobs, Request};
use machines::Machine;
use machines::job::State;
use rusqlite::{OptionalExtension, params};
use tracker::Tracker;

use crate::{Cx, Error, JOBS_DIR, LANE_ACTOR, Stop};

pub struct Launch<'r> {
    pub command: Vec<String>,
    pub dir: &'r Path,
    pub env: BTreeMap<String, String>,
    pub memory_max: Option<u64>,
}

pub struct Waited {
    pub job: Job,
    pub timed_out: bool,
}

impl Cx<'_> {
    pub(crate) fn found_by_tag(&mut self, seq: u32) -> Result<Option<Job>, Stop> {
        let tag = self.tag(seq);
        Ok(Jobs::new(self.store, self.os)
            .by_tag(&tag)
            .map_err(Error::from)?)
    }

    pub(crate) fn launch(&mut self, seq: u32, launch: Launch<'_>) -> Result<Job, Stop> {
        let output_dir = self.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
            what: "create",
            path: output_dir.clone(),
            source,
        })?;
        let mut env = self.passed_env.clone();
        env.extend(launch.env);
        let request = Request {
            command: launch.command,
            dir: launch.dir.to_path_buf(),
            env,
            output_dir,
            memory_max: launch.memory_max,
            stop_timeout: self.settings.stop_timeout,
            tag: Some(self.tag(seq)),
        };
        let now = self.clock.now();
        Ok(Jobs::new(self.store, self.os)
            .launch(&request, &self.settings.holder, now)
            .map_err(Error::from)?)
    }

    pub(crate) fn wait(
        &mut self,
        id: JobId,
        time_limit: SignedDuration,
        stops_after_submit: Option<i64>,
    ) -> Result<Waited, Stop> {
        let mut asked = false;
        let mut timed_out = false;
        loop {
            let now = self.clock.now();
            let job = Jobs::new(self.store, self.os)
                .observe(id, now)
                .map_err(Error::from)?;
            if job.state.is_final() {
                return Ok(Waited { job, timed_out });
            }
            let past_limit = now.duration_since(job.launched_at) > time_limit;
            if past_limit && job.state == State::Stopping {
                timed_out = true;
            }
            if past_limit && !asked && job.state != State::Stopping {
                let note = format!("ran past its limit of {time_limit:#}");
                Jobs::new(self.store, self.os)
                    .stop(id, LANE_ACTOR, &note, now)
                    .map_err(Error::from)?;
                asked = true;
                timed_out = true;
            }
            if !asked
                && job.state != State::Stopping
                && let Some(effect) = stops_after_submit
                && let Some(submitted_at) = self.submitted_at(effect)?
                && now.duration_since(submitted_at) >= self.settings.submit_grace
            {
                let note = format!(
                    "it had submitted and kept running for {:#}",
                    self.settings.submit_grace
                );
                Jobs::new(self.store, self.os)
                    .stop(id, LANE_ACTOR, &note, now)
                    .map_err(Error::from)?;
                asked = true;
            }
            if let Err(stop) = self.keep_lease(now) {
                self.stop_job(id, "the claim on its task was lost");
                return Err(stop);
            }
            self.clock.sleep(self.settings.poll);
        }
    }

    fn submitted_at(&self, effect: i64) -> Result<Option<jiff::Timestamp>, Error> {
        let at: Option<i64> = self
            .store
            .sql()
            .query_row(
                "SELECT at FROM submission WHERE effect = ?1",
                params![effect],
                |row| row.get(0),
            )
            .optional()?;
        at.map(|at| {
            jiff::Timestamp::from_millisecond(at).map_err(|_| Error::Corrupt {
                effect,
                column: "submission.at",
                value: at.to_string(),
            })
        })
        .transpose()
    }

    fn keep_lease(&mut self, now: jiff::Timestamp) -> Result<(), Stop> {
        let task = self.fenced(self.store.sql(), now)?;
        if task.state != machines::task::State::Claimed {
            return Ok(());
        }
        let remaining = task
            .lease_until
            .map_or(SignedDuration::ZERO, |until| until.duration_since(now));
        if remaining < self.settings.lease_ttl / 2 {
            Tracker::new(self.store)
                .renew(self.task.id, self.attempt, self.settings.lease_ttl, now)
                .map_err(Stop::from_fence)?;
        }
        Ok(())
    }

    fn stop_job(&mut self, id: JobId, note: &str) {
        let now = self.clock.now();
        if let Err(error) = Jobs::new(self.store, self.os).stop(id, LANE_ACTOR, note, now) {
            tracing::warn!(
                name: "job.stop_failed",
                machine = State::NAME,
                id = id.0,
                why = %error,
                "job.stop_failed"
            );
        }
    }
}

pub fn ended_in_words(waited: &Waited, time_limit: SignedDuration) -> String {
    if waited.timed_out {
        return format!("ran past its limit of {time_limit:#}");
    }
    waited.job.ending.as_ref().map_or_else(
        || String::from("ended with no ending recorded"),
        |ending| ending.ended.to_string(),
    )
}

pub fn run_ms(job: &Job) -> i64 {
    job.ended_at.map_or(0, |ended| {
        i64::try_from(ended.duration_since(job.launched_at).as_millis()).unwrap_or(i64::MAX)
    })
}
