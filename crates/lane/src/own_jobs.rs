use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId};
use machines::Machine;
use machines::job::State;
use rusqlite::Connection;
use store::Store;

use crate::Error;
use crate::check_wait::Leaves;
use crate::command::{HowItRan, Run};
use crate::dev_server::dev_server_of_tag;
use crate::early_failure::AnswersAt;
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::owner_check::OwnerChecks;
use crate::session_build::SessionBuildTag;
use crate::session_jobs::{
    JobNow, JobStart, follow_job, how_in_words, run_as_recorded, whole_seconds, why_stopped,
};
use crate::tools::{
    Budget, CheckRunner, DEV_SERVER_TOOL, SESSION_ACTOR, SessionScope, Unanswered, ended_job,
};
use crate::work::{CheckRunTag, SessionCopyTag, SessionJobTag, StepTag, attempt_of_job};

pub const JOB_RUN_TAG: &str = "run:";
pub const HAD_ENDED_BEFORE_ITS_STOP: &str = "Nothing was stopped, it had already ended: ";
pub const TOLD_TO_STOP: &str = "was told to stop";
pub const LEFT_TO_OTHERS: &str = "was not stopped";
const LAST_ENDED: usize = 5;
const NO_JOB_YET: &str = "This session has started no job.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedAs {
    Job,
    Check,
    Fix,
    Review,
    OnACopy,
}

impl StartedAs {
    fn mark(self) -> &'static str {
        match self {
            StartedAs::Job => "",
            StartedAs::Check => " (a check)",
            StartedAs::Fix => " (a fix)",
            StartedAs::Review => " (a review)",
            StartedAs::OnACopy => " (on a copy of the files)",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct OwnJob {
    pub(crate) started_as: StartedAs,
    pub(crate) run: Run,
    pub(crate) job: Job,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobStanding {
    Starting,
    Running,
    Stopping { why: Option<String> },
    Ended { at: Option<Timestamp>, how: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedJob {
    pub job: JobId,
    pub name: String,
    pub started_as: StartedAs,
    pub ran: SignedDuration,
    pub standing: JobStanding,
}

impl ListedJob {
    fn read(runner: &mut CheckRunner<'_>, own: OwnJob) -> Result<ListedJob, Error> {
        let now = runner.clock.now();
        let job = match own.job.state.is_final() {
            true => own.job,
            false => runner.jobs().observe(own.job.id, now)?,
        };
        let why = why_stopped(runner.store, &job)?;
        let standing = match job.state {
            State::Launching => JobStanding::Starting,
            State::Running => JobStanding::Running,
            State::Stopping => JobStanding::Stopping { why },
            State::Exited | State::Stopped | State::Killed | State::Lost => {
                let (ending, past_limit) = ended_job(&job, runner.store)?;
                let how = HowItRan::of(&ending.ended, past_limit, own.run.time_limit);
                JobStanding::Ended {
                    at: job.ended_at,
                    how: how_in_words(&how, why.as_deref()),
                }
            }
        };
        Ok(ListedJob {
            job: job.id,
            name: own.run.name,
            started_as: own.started_as,
            ran: job.ran_so_far(runner.os, now),
            standing,
        })
    }

    fn ended_at(&self) -> Option<Option<Timestamp>> {
        match &self.standing {
            JobStanding::Ended { at, .. } => Some(*at),
            JobStanding::Starting | JobStanding::Running | JobStanding::Stopping { .. } => None,
        }
    }

    fn in_a_line(&self) -> String {
        let ran = whole_seconds(self.ran);
        let stands = match &self.standing {
            JobStanding::Starting => format!("starting for {ran:#}"),
            JobStanding::Running => format!("running for {ran:#}"),
            JobStanding::Stopping { why: Some(why) } => {
                format!("told to stop and not ended yet, after {ran:#}: {why}")
            }
            JobStanding::Stopping { why: None } => {
                format!("told to stop and not ended yet, after {ran:#}")
            }
            JobStanding::Ended { how, .. } => format!("ended after {ran:#}: {how}"),
        };
        on_one_line(&format!(
            "- job {}, {}{}: {stands}",
            self.job,
            self.name,
            self.started_as.mark()
        ))
    }
}

fn on_one_line(words: &str) -> String {
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn own_jobs_in_words(jobs: Vec<ListedJob>, waiting: &[JobStart]) -> String {
    let (mut ended, mut live): (Vec<_>, Vec<_>) =
        jobs.into_iter().partition(|job| job.ended_at().is_some());
    live.sort_by_key(|job| job.job);
    ended.sort_by_key(|job| std::cmp::Reverse((job.ended_at(), job.job)));
    let left_out = ended.len().saturating_sub(LAST_ENDED);
    let lines: Vec<String> = live
        .iter()
        .map(ListedJob::in_a_line)
        .chain(waiting.iter().filter_map(waits_in_a_line))
        .chain(ended.iter().take(LAST_ENDED).map(ListedJob::in_a_line))
        .collect();
    if lines.is_empty() {
        return String::from(NO_JOB_YET);
    }
    let earlier = match left_out {
        0 => String::new(),
        left_out => format!("\n{left_out} that ended before these are left out."),
    };
    format!(
        "The jobs this session started, those that run or wait first:\n{}{earlier}",
        lines.join("\n")
    )
}

fn waits_in_a_line(start: &JobStart) -> Option<String> {
    let JobStart::StartsLater {
        name,
        no_room,
        since,
        ..
    } = start
    else {
        return None;
    };
    Some(on_one_line(&format!(
        "- no id yet, {name}: waits for room since {since:.0}: {no_room}"
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobStop {
    HadEnded(JobNow),
    Asked(JobNow),
    LeftToOthers { name: String, job: JobId },
}

impl JobStop {
    pub fn in_words(&self) -> String {
        match self {
            JobStop::HadEnded(now) => {
                format!("{HAD_ENDED_BEFORE_ITS_STOP}{}", now.in_words())
            }
            JobStop::Asked(JobNow::Running { name, job, .. }) => format!(
                "the job {name} (job {job}) {TOLD_TO_STOP} and has not ended yet. Call `job` with id {job} to wait for its end."
            ),
            JobStop::Asked(now) => now.in_words(),
            JobStop::LeftToOthers { name, job } => format!(
                "the job {name} (job {job}) {LEFT_TO_OTHERS}: another session waits for the same run. This session no longer waits for it."
            ),
        }
    }

    pub fn now(&self) -> Option<&JobNow> {
        match self {
            JobStop::HadEnded(now) | JobStop::Asked(now) => Some(now),
            JobStop::LeftToOthers { .. } => None,
        }
    }
}

fn stopped_by(session: &str) -> String {
    format!("the session that started it, {session}, stopped it")
}

fn listed(runner: &mut CheckRunner<'_>, own: Vec<OwnJob>) -> Result<Vec<ListedJob>, Error> {
    own.into_iter()
        .map(|own| ListedJob::read(runner, own))
        .collect()
}

fn to_stop(sql: &Connection, own: Vec<OwnJob>, id: JobId) -> Result<OwnJob, Error> {
    match own.into_iter().find(|own| own.job.id == id) {
        Some(own) => Ok(own),
        None => Err(Error::NotThisSessionsToStop {
            job: id.0,
            why: why_not_ours(sql, id)?,
        }),
    }
}

fn why_not_ours(sql: &Connection, id: JobId) -> Result<String, Error> {
    let job = match jobs::load_job(sql, id) {
        Ok(job) => job,
        Err(jobs::Error::NoSuchJob(_)) => return Ok(String::from("there is no job of that id")),
        Err(error) => return Err(error.into()),
    };
    if job.hold().is_ok() {
        return Ok(format!(
            "it is a hold on a slot, which `job hold` began in a shell: end it there with `job release {id}`"
        ));
    }
    let Some(tag) = job.tag.as_deref() else {
        return Ok(String::from(
            "it was started with `job start` in a shell, not by a tool of this session",
        ));
    };
    if tag.starts_with(JOB_RUN_TAG) {
        return Ok(String::from(
            "it was started with `job run` in a shell, not by a tool of this session",
        ));
    }
    if let Some(server) = dev_server_of_tag(tag) {
        return Ok(format!(
            "it is the dev server {server}, which runs on for every session of its checkout: stop it there with the `{DEV_SERVER_TOOL}` tool and its name"
        ));
    }
    if let Some(step) = StepTag::parse(tag) {
        return Ok(format!("a lane started it for unit {}", step.unit));
    }
    if let Some(build) = SessionBuildTag::parse(tag) {
        return Ok(format!(
            "it is a build for unit {}, which every check that uses the build waits for",
            build.unit
        ));
    }
    if let Some((unit, attempt)) = attempt_of_job(tag) {
        return Ok(format!(
            "another session started it, or an earlier prompt of this one, for unit {unit} at attempt {attempt}"
        ));
    }
    Ok(String::from(match OwnerJobTag::parse(tag) {
        Some(_) => "another session started it",
        None => "no tool of a session started it",
    }))
}

struct Stopping<'a> {
    own: OwnJob,
    note: &'a str,
    wait: SignedDuration,
}

impl Stopping<'_> {
    fn stop(
        self,
        runner: &mut CheckRunner<'_>,
        unanswered: &mut Unanswered,
        leaves_it: impl FnOnce(&mut Store, Timestamp) -> Result<bool, Error>,
    ) -> Result<JobStop, Error> {
        let (id, run) = (self.own.job.id, &self.own.run);
        let budget = Budget::start(runner.clock, self.wait);
        let now = runner.clock.now();
        let found = runner.jobs().observe(id, now)?;
        if found.state.is_final() {
            let ended = follow_job(runner, run, id, (budget, AnswersAt::TheEnd), unanswered)?;
            return Ok(JobStop::HadEnded(ended));
        }
        runner.jobs().refuse_one_under_another_runner(&found)?;
        if found.state != State::Stopping && leaves_it(runner.store, now)? {
            return Ok(JobStop::LeftToOthers {
                name: run.name.clone(),
                job: id,
            });
        }
        let after = runner.jobs().stop(id, SESSION_ACTOR, self.note, now)?;
        let stands = follow_job(runner, run, id, (budget, AnswersAt::TheEnd), unanswered)?;
        unanswered.forget(id);
        Ok(match !after.asked && after.job.state.is_final() {
            true => JobStop::HadEnded(stands),
            false => JobStop::Asked(stands),
        })
    }
}

impl SessionScope {
    pub(crate) fn own_jobs(&self, sql: &Connection) -> Result<Vec<OwnJob>, Error> {
        let (unit, attempt, effect) = (self.unit.id, self.attempt, self.effect);
        let mut own = Vec::new();
        for job in jobs::jobs_tagged_from(sql, &SessionJobTag::of_session(unit, attempt, effect))? {
            let tag = job.tag.as_deref().and_then(SessionJobTag::parse);
            if let Some(offered) = tag.and_then(|tag| self.ask.may_start.get(tag.offered)) {
                own.push(OwnJob {
                    started_as: StartedAs::Job,
                    run: offered.as_started(&job.spec.command),
                    job,
                });
            }
        }
        for job in jobs::jobs_tagged_from(sql, &CheckRunTag::of_session(unit, attempt, effect))? {
            let tag = job.tag.as_deref().and_then(CheckRunTag::parse);
            if let Some(check) = tag.and_then(|tag| self.ask.may_run.get(tag.check)) {
                own.push(OwnJob {
                    started_as: StartedAs::Check,
                    run: Run::from(check),
                    job,
                });
            }
        }
        for job in
            jobs::jobs_tagged_from(sql, &SessionCopyTag::of_session((unit, attempt, effect)))?
        {
            own.push(OwnJob {
                started_as: StartedAs::OnACopy,
                run: run_as_recorded(sql, &job)?,
                job,
            });
        }
        Ok(own)
    }

    pub fn listed_jobs(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<ListedJob>, Error> {
        let own = self.own_jobs(runner.store.sql()?)?;
        listed(runner, own)
    }

    pub fn stop_job(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        wait: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStop, Error> {
        let sql = runner.store.sql()?;
        let stopping = Stopping {
            own: to_stop(sql, self.own_jobs(sql)?, id)?,
            note: &stopped_by(&self.session),
            wait,
        };
        stopping.stop(runner, unanswered, |_, _| Ok(false))
    }
}

impl OwnerScope {
    fn own_jobs(&self, sql: &Connection) -> Result<Vec<OwnJob>, Error> {
        self.started_itself(sql)?
            .into_iter()
            .map(|(tag, job)| {
                Ok(OwnJob {
                    started_as: self.started_as(sql, &tag, &job)?,
                    run: self.run_of(sql, &tag, &job)?,
                    job,
                })
            })
            .collect()
    }

    pub fn listed_jobs(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<ListedJob>, Error> {
        let own = self.own_jobs(runner.store.sql()?)?;
        listed(runner, own)
    }

    pub fn stop_job(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        wait: SignedDuration,
        (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
    ) -> Result<JobStop, Error> {
        let sql = runner.store.sql()?;
        let note = stopped_by(self.holder.as_deref().unwrap_or(&self.server));
        let stopping = Stopping {
            own: to_stop(sql, self.own_jobs(sql)?, id)?,
            note: &note,
            wait,
        };
        let stop = stopping.stop(runner, unanswered, |store, now| {
            self.leaves_it_to_others(store, id, (Leaves::EveryCheckout, &note), now)
        })?;
        if !matches!(stop, JobStop::HadEnded(_)) {
            checks.forget(id);
        }
        Ok(stop)
    }
}
