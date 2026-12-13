use std::path::PathBuf;

use jiff::SignedDuration;
use jobs::{Job, JobId, Jobs, NoRoom, Request};
use machines::Machine;
use machines::job::State;

use crate::command::Run;
use crate::session::WF_STATE_DIR;
use crate::session_jobs::{JobNow, JobStart, follow_job};
use crate::tools::{Budget, CheckRunner, SESSION_ACTOR, Unanswered, past_its_limit};
use crate::{Error, JOBS_DIR};

pub const OWNER_SESSION_ENDED: &str = "the owner's session that started it has ended";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerJobTag {
    pub server: String,
    pub offered: usize,
    pub run: u32,
    pub limit_ms: i64,
}

impl OwnerJobTag {
    pub const PREFIX: &str = "o";

    pub fn parse(tag: &str) -> Option<OwnerJobTag> {
        let rest = tag.strip_prefix(OwnerJobTag::PREFIX)?;
        let (server, rest) = rest.split_once(".j")?;
        let (offered, rest) = rest.split_once(".r")?;
        let (run, limit_ms) = rest.split_once(".l")?;
        let plain = !server.is_empty() && server.chars().all(|c| c.is_ascii_alphanumeric());
        plain.then_some(())?;
        Some(OwnerJobTag {
            server: server.to_owned(),
            offered: offered.parse().ok()?,
            run: run.parse().ok()?,
            limit_ms: limit_ms.parse().ok()?,
        })
    }

    pub fn of_server(server: &str) -> String {
        format!("{}{server}.j", OwnerJobTag::PREFIX)
    }

    pub fn of_offered(server: &str, offered: usize) -> String {
        format!("{}{offered}.r", OwnerJobTag::of_server(server))
    }
}

impl OwnerJobTag {
    pub fn time_limit(&self) -> SignedDuration {
        SignedDuration::from_millis(self.limit_ms)
    }
}

impl std::fmt::Display for OwnerJobTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}.l{}",
            OwnerJobTag::of_offered(&self.server, self.offered),
            self.run,
            self.limit_ms
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerScope {
    pub server: String,
    pub checkout: PathBuf,
    pub may_start: Vec<Run>,
}

pub fn fresh_server_id() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

impl OwnerScope {
    pub fn new(checkout: PathBuf, may_start: Vec<Run>) -> OwnerScope {
        OwnerScope {
            server: fresh_server_id(),
            checkout,
            may_start,
        }
    }

    pub fn job_names(&self) -> Vec<&str> {
        self.may_start.iter().map(|run| run.name.as_str()).collect()
    }

    fn live(job: &Job) -> bool {
        !job.state.is_final() && job.state != State::Stopping
    }

    pub fn start_job(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        wait_for_room: SignedDuration,
    ) -> Result<JobStart, Error> {
        let Some((offered, run)) = self
            .may_start
            .iter()
            .enumerate()
            .find(|(_, run)| run.name == name)
        else {
            return Err(Error::NotMayStart {
                name: name.to_owned(),
                names: self.job_names().join(", "),
            });
        };
        let span = tracing::info_span!(
            "start_job",
            owner_session = self.server,
            job_name = run.name
        );
        let _entered = span.enter();
        let mut last_run = 0;
        let prefix = OwnerJobTag::of_offered(&self.server, offered);
        for job in Jobs::new(runner.store, runner.os).tagged_from(&prefix)? {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            last_run = last_run.max(tag.run);
            let job = Jobs::new(runner.store, runner.os).observe(job.id, runner.clock.now())?;
            if OwnerScope::live(&job) {
                return Ok(JobStart::Started {
                    name: run.name.clone(),
                    job: job.id,
                    already_running: true,
                });
            }
        }
        let tag = OwnerJobTag {
            server: self.server.clone(),
            offered,
            run: last_run + 1,
            limit_ms: i64::try_from(run.time_limit.as_millis()).unwrap_or(i64::MAX),
        };
        let budget = Budget::start(runner.clock, wait_for_room);
        Ok(match self.launch(runner, run, tag.to_string(), budget)? {
            Ok(job) => {
                tracing::info!(
                    name: "job.started_by_owner_session",
                    owner_session = self.server,
                    run = run.name,
                    job = job.id.0,
                    "job.started_by_owner_session"
                );
                JobStart::Started {
                    name: run.name.clone(),
                    job: job.id,
                    already_running: false,
                }
            }
            Err(no_room) => JobStart::WaitingForRoom {
                name: run.name.clone(),
                no_room,
            },
        })
    }

    fn launch(
        &self,
        runner: &mut CheckRunner<'_>,
        run: &Run,
        tag: String,
        budget: Budget,
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        let output_dir = runner.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
            what: "create",
            path: output_dir.clone(),
            source,
        })?;
        let mut env = runner.passed_env.clone();
        env.insert(
            String::from(WF_STATE_DIR),
            runner.state_dir.to_string_lossy().into_owned(),
        );
        let request = Request {
            sandbox: None,
            command: run.command.clone(),
            dir: self.checkout.clone(),
            env,
            output_dir,
            memory_max: run.memory_max,
            memory_needed: run.memory_needed,
            slots: run.slots.clone(),
            stop_timeout: runner.stop_timeout,
            time_limit: Some(run.time_limit),
            tag: Some(tag),
        };
        loop {
            let now = runner.clock.now();
            match runner.admitting().launch(&request, SESSION_ACTOR, now) {
                Ok(job) => return Ok(Ok(job)),
                Err(jobs::Error::NoRoom(no_room)) if budget.left(runner.clock).is_zero() => {
                    return Ok(Err(no_room));
                }
                Err(jobs::Error::NoRoom(_)) => {
                    runner
                        .clock
                        .sleep(runner.room_poll.min(budget.left(runner.clock)));
                }
                Err(other) => return Err(other.into()),
            }
        }
    }

    fn started(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<(OwnerJobTag, Job)>, Error> {
        let mut started = Vec::new();
        for job in
            Jobs::new(runner.store, runner.os).tagged_from(&OwnerJobTag::of_server(&self.server))?
        {
            if let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse)
                && tag.server == self.server
            {
                started.push((tag, job));
            }
        }
        Ok(started)
    }

    pub fn job(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        wait: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobNow, Error> {
        let started = self.started(runner)?;
        let not_ours = || Error::NotStartedBySession {
            job: id.0,
            started: crate::session_jobs::job_list(
                &started.iter().map(|(_, job)| job.id).collect::<Vec<_>>(),
            ),
        };
        let Some((tag, _)) = started.iter().find(|(_, job)| job.id == id) else {
            return Err(not_ours());
        };
        let Some(run) = self.may_start.get(tag.offered) else {
            return Err(not_ours());
        };
        let answer = follow_job(
            runner,
            run,
            id,
            Budget::start(runner.clock, wait),
            unanswered,
        )?;
        tracing::info!(
            name: "job.looked_in_on",
            owner_session = self.server,
            job = id.0,
            state = answer.state(),
            "job.looked_in_on"
        );
        Ok(answer)
    }

    pub fn stop_started(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        let mut stopped = Vec::new();
        for (_, job) in self.started(runner)? {
            if job.state.is_final() {
                continue;
            }
            let now = runner.clock.now();
            let job = Jobs::new(runner.store, runner.os).observe(job.id, now)?;
            if OwnerScope::live(&job) {
                Jobs::new(runner.store, runner.os).stop(
                    job.id,
                    SESSION_ACTOR,
                    OWNER_SESSION_ENDED,
                    now,
                )?;
                stopped.push(job.id);
            }
        }
        Ok(stopped)
    }

    pub fn stop_overrun(runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        let mut stopped = Vec::new();
        let every = Jobs::new(runner.store, runner.os).tagged_from(OwnerJobTag::PREFIX)?;
        for job in every {
            let Some(tag) = job.tag.as_deref().and_then(OwnerJobTag::parse) else {
                continue;
            };
            if job.state.is_final() {
                continue;
            }
            let now = runner.clock.now();
            let job = Jobs::new(runner.store, runner.os).observe(job.id, now)?;
            let limit = tag.time_limit();
            if OwnerScope::live(&job) && now.duration_since(job.launched_at) > limit {
                Jobs::new(runner.store, runner.os).stop_past_limit(
                    job.id,
                    SESSION_ACTOR,
                    &past_its_limit(limit),
                    limit,
                    now,
                )?;
                tracing::info!(
                    name: "job.stopped_left_by_owner_session",
                    owner_session = tag.server,
                    job = job.id.0,
                    "job.stopped_left_by_owner_session"
                );
                stopped.push(job.id);
            }
        }
        Ok(stopped)
    }
}

#[cfg(test)]
mod tests {
    use super::OwnerJobTag;
    use crate::work::{CheckRunTag, SessionJobTag, StepTag};

    #[test]
    fn an_owner_job_tag_reads_back_and_is_never_taken_for_a_units() {
        let tag = OwnerJobTag {
            server: String::from("0193abcdef"),
            offered: 2,
            run: 3,
            limit_ms: 60_000,
        };
        let shown = tag.to_string();
        assert_eq!(shown, "o0193abcdef.j2.r3.l60000");
        assert_eq!(OwnerJobTag::parse(&shown), Some(tag));
        assert!(StepTag::parse(&shown).is_none());
        assert!(CheckRunTag::parse(&shown).is_none());
        assert!(SessionJobTag::parse(&shown).is_none());
        for unit_tag in ["t1.a1.s2", "t1.a1.e3.c0.r1", "t1.a1.e3.j0.r1"] {
            assert!(OwnerJobTag::parse(unit_tag).is_none(), "{unit_tag}");
        }
    }
}
