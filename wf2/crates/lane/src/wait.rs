use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use jiff::Timestamp;
use jobs::{Job, JobId, Jobs, NoRoom, Policy, Request};
use machines::Machine;
use machines::job::State;
use rusqlite::{OptionalExtension, params};
use tracker::Tracker;

use crate::check::RunCheck;
use crate::tools::{SESSION_ENDED, SESSION_SUBMITTED, live_check_runs, past_its_limit};
use crate::{Cx, Error, JOBS_DIR, LANE_ACTOR, ROOM_LOG_EVERY, Stop};

pub struct Launch<'r> {
    pub command: Vec<String>,
    pub dir: &'r Path,
    pub env: BTreeMap<String, String>,
    pub memory_max: Option<u64>,
    pub memory_needed: Option<u64>,
    pub slots: Vec<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct Watch<'w> {
    pub effect: i64,
    pub checks: &'w [RunCheck],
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
            memory_needed: launch.memory_needed,
            slots: launch.slots,
            stop_timeout: self.settings.stop_timeout,
            tag: Some(self.tag(seq)),
        };
        let mut first_refused: Option<Timestamp> = None;
        let mut logged_at: Option<Timestamp> = None;
        loop {
            let now = self.clock.now();
            let policy = self.policy()?;
            match Jobs::new(self.store, self.os).with_policy(policy).launch(
                &request,
                &self.settings.holder,
                now,
            ) {
                Ok(job) => {
                    if let Some(since) = first_refused {
                        tracing::info!(
                            name: "job.found_room",
                            task = self.task.id.0,
                            attempt = self.attempt,
                            tag = request.tag,
                            job = job.id.0,
                            needed = request.memory_needed,
                            slots = request.slots.join(","),
                            waited_ms = now.duration_since(since).as_millis(),
                            "job.found_room"
                        );
                    }
                    return Ok(job);
                }
                Err(jobs::Error::NoRoom(no_room)) => {
                    let since = *first_refused.get_or_insert(now);
                    if logged_at.is_none_or(|logged| now.duration_since(logged) >= ROOM_LOG_EVERY) {
                        log_waits_for_room(self, &request, &no_room, now.duration_since(since));
                        logged_at = Some(now);
                    }
                    self.keep_lease(now)?;
                    self.clock.sleep(self.settings.room_poll);
                }
                Err(other) => return Err(Error::from(other).into()),
            }
        }
    }

    pub(crate) fn policy(&self) -> Result<Policy, Error> {
        Policy::for_machine(
            self.settings.memory_reserve,
            self.settings.machine_file.as_deref(),
        )
        .map_err(|bad| Error::Jobs(bad.into()))
    }

    pub(crate) fn wait(
        &mut self,
        id: JobId,
        time_limit: SignedDuration,
        session: Option<Watch<'_>>,
    ) -> Result<Waited, Stop> {
        let mut asked = false;
        let mut timed_out = false;
        loop {
            let now = self.clock.now();
            let job = Jobs::new(self.store, self.os)
                .observe(id, now)
                .map_err(Error::from)?;
            if job.state.is_final() {
                if let Some(watch) = session {
                    self.stop_check_runs(watch, SESSION_ENDED, now)?;
                }
                return Ok(Waited { job, timed_out });
            }
            if let Some(watch) = session {
                self.stop_check_runs_past_their_limit(watch, now)?;
            }
            let past_limit = now.duration_since(job.launched_at) > time_limit;
            if past_limit && job.state == State::Stopping {
                timed_out = true;
            }
            if past_limit && !asked && job.state != State::Stopping {
                let note = past_its_limit(time_limit);
                Jobs::new(self.store, self.os)
                    .stop(id, LANE_ACTOR, &note, now)
                    .map_err(Error::from)?;
                asked = true;
                timed_out = true;
            }
            if !asked
                && job.state != State::Stopping
                && let Some(watch) = session
                && let Some(submitted_at) = self.submitted_at(watch.effect)?
                && now.duration_since(submitted_at) >= self.settings.submit_grace
            {
                let note = format!(
                    "it had submitted and kept running for {:#}",
                    self.settings.submit_grace
                );
                Jobs::new(self.store, self.os)
                    .stop(id, LANE_ACTOR, &note, now)
                    .map_err(Error::from)?;
                self.stop_check_runs(watch, SESSION_SUBMITTED, now)?;
                asked = true;
            }
            if let Err(stop) = self.keep_lease(now) {
                self.stop_job(id, "the claim on its task was lost");
                return Err(stop);
            }
            self.clock.sleep(self.settings.poll);
        }
    }

    fn stop_check_runs(
        &mut self,
        watch: Watch<'_>,
        note: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut jobs = Jobs::new(self.store, self.os);
        for (_, run) in live_check_runs(&mut jobs, self.task.id, self.attempt, watch.effect, now)? {
            jobs.stop(run.id, LANE_ACTOR, note, now)?;
        }
        Ok(())
    }

    fn stop_check_runs_past_their_limit(
        &mut self,
        watch: Watch<'_>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut jobs = Jobs::new(self.store, self.os);
        for (tag, run) in live_check_runs(&mut jobs, self.task.id, self.attempt, watch.effect, now)?
        {
            let Some(check) = watch.checks.get(tag.check) else {
                continue;
            };
            if now.duration_since(run.launched_at) > check.time_limit {
                jobs.stop(run.id, LANE_ACTOR, &past_its_limit(check.time_limit), now)?;
            }
        }
        Ok(())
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
        let task = self.fenced(self.store.sql())?;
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

fn log_waits_for_room(cx: &Cx<'_>, request: &Request, no_room: &NoRoom, waited: SignedDuration) {
    let room = &no_room.room;
    tracing::info!(
        name: "job.waits_for_room",
        task = cx.task.id.0,
        attempt = cx.attempt,
        tag = request.tag,
        needed = no_room.needed,
        slots = no_room.slots.join(","),
        available = room.available.known(),
        reserve = room.reserve,
        held_for_others = room.held_for_others(),
        left = room.left(),
        waited_ms = waited.as_millis(),
        why = %no_room,
        "job.waits_for_room"
    );
}

pub fn ended_in_words(waited: &Waited, time_limit: SignedDuration) -> String {
    if waited.timed_out {
        return past_its_limit(time_limit);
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
