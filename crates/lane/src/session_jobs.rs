use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};
use jobs::{EarlierGoodRuns, Ended, Job, JobId, Jobs, NoRoom};
use machines::Machine;
use machines::job::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::UnitId;

use crate::check::{Judged, output_tail, verdict_of};
use crate::command::{HowItRan, Ran, Run};
use crate::early_failure::{AnswersAt, output_so_far};
use crate::how_it_goes::{HowItGoes, earlier_as_a_sentence};
use crate::own_jobs::OwnJob;
use crate::owner::OwnerJobTag;
use crate::session::shell_join;
use crate::tools::{
    Budget, CheckRunner, RoomWithin, RunIn, SESSION_ACTOR, SessionScope, StartsLater, Unanswered,
    ended_job, live_check_runs, past_its_limit, unless_begun_meanwhile,
};
use crate::wait::run_ms;
use crate::what_failed::{
    ReadForASession, failures_in_short, last_lines_of_a_pass, shown_then_tail,
    shown_though_it_passed, shown_to_a_session,
};
use crate::work::SessionJobTag;
use crate::{Error, LANE_ACTOR};

const WHEN_THE_UNIT_IS_SUBMITTED: &str =
    "when you submit the unit, unless you submit waits with its id as job";

pub const APPS_STOP_A_BACKGROUND_COMMAND_AFTER: SignedDuration = SignedDuration::from_mins(30);
pub const BACKGROUND_WAIT: SignedDuration = SignedDuration::from_mins(25);
const _: () = assert!(
    BACKGROUND_WAIT.as_secs() < APPS_STOP_A_BACKGROUND_COMMAND_AFTER.as_secs(),
    "end the background wait before an app stops it, or the session is never told that its jobs still run: lower BACKGROUND_WAIT"
);

pub fn background_wait(wf: &[String], jobs: &BTreeSet<JobId>) -> String {
    background_wait_with(wf, jobs, Vec::new())
}

pub fn background_wait_then_take(wf: &[String], job: JobId, unit: UnitId) -> String {
    let then_take = vec![String::from("--then-take"), unit.to_string()];
    background_wait_with(wf, &BTreeSet::from([job]), then_take)
}

fn background_wait_with(wf: &[String], jobs: &BTreeSet<JobId>, more: Vec<String>) -> String {
    let mut words = wf.to_vec();
    words.extend(["job", "wait"].map(String::from));
    words.extend(jobs.iter().map(ToString::to_string));
    words.extend(more);
    words.extend([String::from("--timeout"), format!("{BACKGROUND_WAIT:#}")]);
    shell_join(&words)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOf {
    Session,
    Checkout,
}

impl JobOf {
    fn read(job: &Job) -> JobOf {
        let tag = job.tag.as_deref().and_then(OwnerJobTag::parse);
        match tag.and_then(|tag| tag.of_checkout_as) {
            Some(_) => JobOf::Checkout,
            None => JobOf::Session,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Began {
    Now {
        earlier: EarlierGoodRuns,
    },
    Before {
        since: Timestamp,
        ran: SignedDuration,
        goes: Box<HowItGoes>,
    },
}

impl Began {
    fn in_words(&self) -> String {
        match self {
            Began::Now { earlier } => earlier_as_a_sentence(earlier),
            Began::Before { since, ran, goes } => format!(
                "It started at {since}, {:#} ago. {}",
                whole_seconds(*ran),
                goes.in_words()
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobStart {
    Started {
        name: String,
        job: JobId,
        of: JobOf,
        began: Began,
    },
    WaitingForRoom {
        name: String,
        no_room: Box<NoRoom>,
    },
    StartsLater {
        name: String,
        no_room: String,
        since: Timestamp,
        time_limit: SignedDuration,
    },
    NotStarted {
        name: String,
        why: String,
    },
}

pub(crate) fn why_never_started(job: &Job) -> Option<&str> {
    if job.state != State::Lost {
        return None;
    }
    Some(match job.ending.as_ref().map(|ending| &ending.ended) {
        Some(Ended::Lost { why }) => why,
        _ => "it was lost, and no reason was recorded",
    })
}

impl JobStart {
    pub(crate) fn of_running(
        runner: &mut CheckRunner<'_>,
        name: String,
        job: &Job,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        runner.jobs().refuse_one_under_another_runner(job)?;
        Ok(JobStart::Started {
            name,
            job: job.id,
            of: JobOf::read(job),
            began: Began::Before {
                since: job.launched_at,
                ran: job.ran_so_far(runner.os, runner.clock.now()),
                goes: Box::new(HowItGoes::look(runner, job, unanswered)?),
            },
        })
    }

    pub(crate) fn of_launch(
        runner: &mut CheckRunner<'_>,
        name: String,
        launched: Result<Job, Box<NoRoom>>,
    ) -> Result<JobStart, Error> {
        let job = match launched {
            Ok(job) => job,
            Err(no_room) => return Ok(JobStart::WaitingForRoom { name, no_room }),
        };
        Ok(match why_never_started(&job) {
            Some(why) => JobStart::NotStarted {
                name,
                why: why.to_owned(),
            },
            None => JobStart::Started {
                name,
                job: job.id,
                of: JobOf::read(&job),
                began: Began::Now {
                    earlier: runner.jobs().earlier_good_runs(&job)?,
                },
            },
        })
    }

    pub fn in_words(&self) -> String {
        match self {
            JobStart::Started {
                name,
                job,
                began: began @ Began::Now { .. },
                ..
            } => format!(
                "started the job {name} as job {job}. It runs on its own, under its time limit. {} Call `job` with id {job} to see how it is going, or, when there is nothing else to do until it ends, submit waits with job {job}: the session ends and the next one continues it with how the job ended.",
                began.in_words()
            ),
            JobStart::Started {
                name,
                job,
                began: began @ Began::Before { .. },
                ..
            } => format!(
                "not started again: the job {name} is still running as job {job}. {} Call `job` with id {job} to see how it is going, or submit waits with job {job}.",
                began.in_words()
            ),
            JobStart::WaitingForRoom { name, no_room } => format!(
                "the job {name} has not started: {no_room}. Make the same start_job call to try again."
            ),
            JobStart::StartsLater {
                name,
                no_room,
                since,
                time_limit,
            } => format!(
                "the job {name} waits for room since {since:.0}: {no_room}. wf starts it once there is room, with no further call. The wait ends without a start when this session ends, or {time_limit:#} after it began, the job's own time limit. Call `job` with name {name:?} to see how it stands, and with its id once it runs. The same start_job call begins no second wait."
            ),
            JobStart::NotStarted { name, why } => format!(
                "the job {name} did not start: {why}. There is no job to follow or wait on. Make the same start_job call to try again."
            ),
        }
    }

    pub fn in_owner_words(&self, background_wait: &str) -> String {
        self.owner_words("when this session ends", background_wait)
    }

    pub fn in_taken_unit_words(&self, background_wait: &str) -> String {
        self.owner_words(WHEN_THE_UNIT_IS_SUBMITTED, background_wait)
    }

    fn owner_words(&self, stop: &str, background_wait: &str) -> String {
        match self {
            JobStart::Started {
                name,
                job,
                of,
                began,
            } => {
                let started = match began {
                    Began::Now { .. } => format!("started the job {name} as job {job}"),
                    Began::Before { .. } => {
                        format!("not started again: the job {name} is still running as job {job}")
                    }
                };
                let goes = began.in_words();
                let runs = match of {
                    JobOf::Session => {
                        format!("It runs on its own, under its time limit, and is stopped {stop}.")
                    }
                    JobOf::Checkout => format!(
                        "It belongs to this checkout: it runs on after this session ends, until it is done or at its time limit, and any session here finds it by calling `job` with name {name:?}. To stop it before that, run the factory's command `job stop {job}`."
                    ),
                };
                format!(
                    "{started}. {runs} {goes} To be woken when the first of this session's running jobs ends, run this command in the background, in place of any earlier one: `{background_wait}`. It says which job ended, how, and which still run: run it again without the ids that ended. After {BACKGROUND_WAIT:#} with none ended it exits 2 and the jobs keep running: run it again. Call `job` with id {job} to see how it is going; do not poll it with sleep in Bash."
                )
            }
            JobStart::WaitingForRoom { .. }
            | JobStart::StartsLater { .. }
            | JobStart::NotStarted { .. } => self.in_words(),
        }
    }

    pub fn job(&self) -> Option<JobId> {
        match self {
            JobStart::Started { job, .. } => Some(*job),
            JobStart::WaitingForRoom { .. }
            | JobStart::StartsLater { .. }
            | JobStart::NotStarted { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobNow {
    Ended {
        of: JobOf,
        ended_at: Option<Timestamp>,
        ran: Ran,
        judged: Judged,
        what_failed: Option<Box<ReadForASession>>,
        output_tail: String,
        why_stopped: Option<String>,
    },
    Running {
        name: String,
        job: JobId,
        of: JobOf,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: std::path::PathBuf,
        failed_so_far: Option<String>,
        output_tail: String,
        goes: Box<HowItGoes>,
        may_be_waited_on: bool,
    },
}

pub(crate) fn whole_seconds(duration: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(duration.as_secs())
}

impl JobNow {
    pub fn in_words(&self) -> String {
        match self {
            JobNow::Ended {
                of,
                ended_at,
                ran,
                what_failed,
                output_tail,
                why_stopped,
                ..
            } => {
                let mut how = ran_or_stopped_in_words(ran, why_stopped.as_deref());
                if let (JobOf::Checkout, Some(at)) = (of, ended_at) {
                    how.push_str(&format!(" It ended at {at:.0}."));
                }
                ended_in_words(&how, ran, what_failed.as_deref(), output_tail)
            }
            JobNow::Running {
                name,
                job,
                since,
                ran,
                time_limit,
                output,
                failed_so_far,
                output_tail,
                goes,
                may_be_waited_on,
                ..
            } => {
                let go_on = match may_be_waited_on {
                    true => format!(
                        "Call `job` again to keep waiting, or submit waits with job {job} to end this session and continue when it ends"
                    ),
                    false => String::from(
                        "Call `job` again, or the tool that started it, to keep waiting",
                    ),
                };
                format!(
                    "the job {name} (job {job}) is still running: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}. Its output is in {}. {go_on}; do not poll it with sleep in Bash. {} {}",
                    whole_seconds(*ran),
                    output.display(),
                    goes.in_words(),
                    output_so_far(failed_so_far.as_deref(), output_tail)
                )
            }
        }
    }

    pub fn in_owner_words(&self) -> String {
        self.owner_words("when this session ends")
    }

    pub fn in_taken_unit_words(&self) -> String {
        self.owner_words(match self {
            JobNow::Running {
                may_be_waited_on: false,
                ..
            } => "when you submit the unit",
            JobNow::Running { .. } | JobNow::Ended { .. } => WHEN_THE_UNIT_IS_SUBMITTED,
        })
    }

    fn owner_words(&self, stop: &str) -> String {
        match self {
            JobNow::Ended { .. } => self.in_words(),
            JobNow::Running {
                name,
                job,
                of,
                since,
                ran,
                time_limit,
                output,
                failed_so_far,
                output_tail,
                goes,
                may_be_waited_on: _,
            } => {
                let or_when = match of {
                    JobOf::Session => format!(", or {stop}"),
                    JobOf::Checkout => String::from(
                        ". It belongs to this checkout and runs on after this session ends",
                    ),
                };
                format!(
                    "the job {name} (job {job}) is still running: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}{or_when}. Its output is in {}. Call `job` again to keep waiting; do not poll it with sleep in Bash. {} {}",
                    whole_seconds(*ran),
                    output.display(),
                    goes.in_words(),
                    output_so_far(failed_so_far.as_deref(), output_tail)
                )
            }
        }
    }

    pub fn state(&self) -> &'static str {
        match self {
            JobNow::Ended { .. } => "ended",
            JobNow::Running { .. } => "running",
        }
    }
}

fn ended_in_words(
    how: &str,
    ran: &Ran,
    what_failed: Option<&ReadForASession>,
    output_tail: &str,
) -> String {
    if ran.succeeded() {
        let shown = shown_though_it_passed(what_failed)
            .map_or_else(String::new, |shown| format!(" {shown}"));
        return format!(
            "{how}{shown} Its output ends:\n{}",
            last_lines_of_a_pass(output_tail)
        );
    }
    match failures_in_short(what_failed) {
        Some(shown) => format!("{how}\n{}", shown_then_tail(Some(&shown), output_tail)),
        None => format!("{how} Its output ends:\n{output_tail}"),
    }
}

pub(crate) fn how_in_words(how: &HowItRan, why_stopped: Option<&str>) -> String {
    match (why_stopped, how) {
        (Some(""), _) => String::from("was stopped"),
        (Some(why), _) => format!("was stopped: {why}"),
        (None, HowItRan::Exited { code: 0 }) => String::from("succeeded (exit 0)"),
        (None, HowItRan::Exited { code }) => format!("failed (exit {code})"),
        (None, other) => other.to_string(),
    }
}

pub fn ran_in_words(ran: &Ran) -> String {
    ran_or_stopped_in_words(ran, None)
}

fn ran_or_stopped_in_words(ran: &Ran, why_stopped: Option<&str>) -> String {
    let how = how_in_words(&ran.how, why_stopped);
    format!(
        "the job {} (job {}) {how}, after {:#}. Its whole output is in {}.",
        ran.name,
        ran.job,
        whole_seconds(SignedDuration::from_millis(ran.ms)),
        ran.output.display()
    )
}

pub(crate) fn job_list(jobs: &[JobId]) -> String {
    match jobs {
        [] => String::from("none"),
        jobs => jobs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    }
}

pub(crate) fn started_by_session(
    sql: &Connection,
    unit: UnitId,
    attempt: u32,
    effect: i64,
) -> Result<Vec<JobId>, Error> {
    started_with(sql, &SessionJobTag::of_session(unit, attempt, effect))
}

fn started_with(sql: &Connection, prefix: &str) -> Result<Vec<JobId>, Error> {
    let tagged: Vec<(i64, String)> = sql
        .prepare("SELECT id, tag FROM job WHERE substr(tag, 1, length(?1)) = ?1 ORDER BY id")?
        .query_map(params![prefix], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(tagged
        .into_iter()
        .filter(|(_, tag)| SessionJobTag::parse(tag).is_some())
        .map(|(id, _)| JobId(id))
        .collect())
}

pub(crate) fn kept_by_waits(sql: &Connection, effect: i64) -> Result<Option<JobId>, Error> {
    let job: Option<Option<i64>> = sql
        .query_row(
            "SELECT job FROM submission WHERE effect = ?1 AND outcome = 'waits'",
            params![effect],
            |row| row.get(0),
        )
        .optional()?;
    Ok(job.flatten().map(JobId))
}

pub(crate) fn kept_by_waits_anywhere(sql: &Connection) -> Result<BTreeSet<JobId>, Error> {
    Ok(sql
        .prepare("SELECT job FROM submission WHERE outcome = 'waits' AND job IS NOT NULL")?
        .query_map([], |row| row.get(0).map(JobId))?
        .collect::<Result<_, _>>()?)
}

#[derive(serde::Deserialize)]
struct MayStartLimits {
    #[serde(default)]
    may_start: Vec<crate::start::LimitOf>,
}

#[derive(serde::Deserialize)]
struct MayStart {
    #[serde(default)]
    may_start: Vec<Run>,
}

pub(crate) fn run_as_recorded(sql: &Connection, job: &Job) -> Result<Run, Error> {
    let tag = job.tag.as_deref().and_then(SessionJobTag::parse);
    let input: Option<String> = match &tag {
        Some(tag) => sql
            .query_row(
                "SELECT input FROM effect WHERE id = ?1 AND kind = 'session'",
                params![tag.effect],
                |row| row.get(0),
            )
            .optional()?,
        None => None,
    };
    let offered = input
        .and_then(|input| serde_json::from_str::<MayStart>(&input).ok())
        .zip(tag)
        .and_then(|(asked, tag)| asked.may_start.into_iter().nth(tag.offered));
    Ok(match offered {
        Some(run) => run.as_started(&job.spec.command),
        None => Run {
            name: shell_join(&job.spec.command),
            command: job.spec.command.clone(),
            time_limit: job.spec.time_limit.unwrap_or(SignedDuration::MAX),
            memory_max: job.spec.memory_max,
            memory_needed: job.spec.memory_needed,
            slots: job.spec.slots.clone(),
        },
    })
}

pub(crate) fn why_stopped(store: &Store, job: &Job) -> Result<Option<String>, Error> {
    if !matches!(job.state, State::Stopping | State::Stopped)
        || jobs::stopped_past_limit(store.sql()?, job.id)?.is_some()
    {
        return Ok(None);
    }
    Ok(store
        .transitions(State::NAME, job.id.0)?
        .into_iter()
        .find(|transition| transition.event == Event::Stop.to_string())
        .map(|transition| transition.note))
}

pub(crate) fn may_start_limits_of(
    sql: &rusqlite::Connection,
    effect: i64,
    this: &os::ThisBuild,
) -> Result<Vec<crate::start::LimitOf>, Error> {
    let input: Option<(String, Option<String>)> = sql
        .query_row(
            "SELECT input, build FROM effect WHERE id = ?1 AND kind = 'session'",
            params![effect],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((input, began_by)) = input else {
        return Ok(Vec::new());
    };
    let limits: Option<MayStartLimits> =
        crate::journal::read_journaled(effect, "input", &input, began_by.as_deref(), this)?;
    Ok(limits.map(|limits| limits.may_start).unwrap_or_default())
}

pub(crate) fn live_session_jobs(
    jobs: &mut Jobs<'_>,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    now: Timestamp,
) -> Result<Vec<(SessionJobTag, Job)>, Error> {
    let mut live = Vec::new();
    for job in jobs.tagged_from(&SessionJobTag::of_session(unit, attempt, effect))? {
        let Some(tag) = job.tag.as_deref().and_then(SessionJobTag::parse) else {
            continue;
        };
        if job.state.is_final() {
            continue;
        }
        let job = jobs.observe(job.id, now)?;
        if !job.state.is_final() && job.state != State::Stopping {
            live.push((tag, job));
        }
    }
    Ok(live)
}

pub(crate) fn stop_session_jobs(
    store: &mut Store,
    os: &dyn os::Os,
    (unit, attempt, effect): (UnitId, u32, i64),
    note: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let kept = kept_by_waits(store.sql()?, effect)?;
    let mut jobs = Jobs::new(store, os);
    for (_, job) in live_session_jobs(&mut jobs, unit, attempt, effect, now)? {
        if Some(job.id) == kept {
            tracing::info!(
                name: "job.kept_for_its_unit",
                unit = unit.0,
                attempt,
                effect,
                job = job.id.0,
                "job.kept_for_its_unit"
            );
            continue;
        }
        jobs.stop(job.id, LANE_ACTOR, note, now)?;
    }
    Ok(())
}

impl SessionScope {
    pub(crate) fn log_if_started(&self, called: &str, launched: &Result<Job, Box<NoRoom>>) {
        let Ok(job) = launched else {
            return;
        };
        if why_never_started(job).is_some() {
            return;
        }
        tracing::info!(
            name: "job.started_by_session",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            run = called,
            job = job.id.0,
            "job.started_by_session"
        );
    }

    pub fn running(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<JobId>, Error> {
        let now = runner.clock.now();
        let (unit, attempt, effect) = (self.unit.id, self.attempt, self.effect);
        let mut jobs = Jobs::new(runner.store, runner.os);
        let started = live_session_jobs(&mut jobs, unit, attempt, effect, now)?;
        let checks = live_check_runs(&mut jobs, unit, attempt, effect, now)?;
        Ok(started
            .into_iter()
            .map(|(_, job)| job.id)
            .chain(checks.into_iter().map(|(_, job)| job.id))
            .collect())
    }

    pub fn job_names(&self) -> Vec<&str> {
        self.ask
            .may_start
            .iter()
            .map(|run| run.name.as_str())
            .collect()
    }

    fn started_at_this_attempt(&self, store: &Store) -> Result<Vec<JobId>, Error> {
        started_with(
            store.sql()?,
            &SessionJobTag::of_attempt(self.unit.id, self.attempt),
        )
    }

    pub fn latest_started_as(
        &self,
        store: &Store,
        name: &str,
    ) -> Result<BTreeMap<String, JobId>, Error> {
        let sql = store.sql()?;
        let mut on_any_target = BTreeMap::new();
        for id in started_by_session(sql, self.unit.id, self.attempt, self.effect)? {
            let job = jobs::load_job(sql, id)?;
            let offered = job
                .tag
                .as_deref()
                .and_then(SessionJobTag::parse)
                .and_then(|tag| self.ask.may_start.get(tag.offered));
            let Some(offered) = offered else {
                continue;
            };
            let run = offered.as_started(&job.spec.command).name;
            if run == name || offered.name == name {
                on_any_target.insert(run, id);
            }
        }
        Ok(match on_any_target.remove_entry(name) {
            Some(exactly) => BTreeMap::from([exactly]),
            None => on_any_target,
        })
    }

    pub fn jobs_of_every_prompt(&self, store: &Store) -> Result<String, Error> {
        Ok(job_list(&self.started_at_this_attempt(store)?))
    }

    pub fn how_a_job_of_any_prompt_stands(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        unanswered: &mut Unanswered,
    ) -> Result<String, Error> {
        let started = self.started_at_this_attempt(runner.store)?;
        if !started.contains(&id) {
            return Err(Error::NotStartedBySession {
                job: id.0,
                started: job_list(&started),
            });
        }
        let found = jobs::load_job(runner.store.sql()?, id)?;
        let run = run_as_recorded(runner.store.sql()?, &found)?;
        let now = follow_job(
            runner,
            &run,
            id,
            (
                Budget::start(runner.clock, SignedDuration::ZERO),
                AnswersAt::TheEnd,
            ),
            unanswered,
        )?;
        let job = jobs::load_job(runner.store.sql()?, id)?;
        Ok(match why_stopped(runner.store, &job)? {
            Some(why) => format!(
                "the job {} (job {id}) was stopped: {why}. Its output is in {}. If its result is still needed, start it again with `start_job`",
                run.name,
                job.spec.output.display()
            ),
            None => now.in_taken_unit_words(),
        })
    }

    pub fn start_job(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        wait_for_room: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        self.start_job_with(runner, name, &[], wait_for_room, unanswered)
    }

    pub fn start_job_with(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        wait_for_room: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let budget = Budget::start(runner.clock, wait_for_room);
        unless_begun_meanwhile(|| {
            let within = RoomWithin::TheCall(budget.left(runner.clock));
            self.start_with_room(runner, name, more_args, within, unanswered)
        })
    }

    pub fn start_job_later(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        later: &StartsLater<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let within = RoomWithin::TheJobsLimit(later);
        let started = self.start_with_room(runner, name, more_args, within, unanswered)?;
        if let JobStart::Started {
            job,
            began: Began::Now { .. },
            ..
        } = &started
            && let Err(over) = self.still_open_and_not_submitted(runner.store)
        {
            let now = runner.clock.now();
            Jobs::new(runner.store, runner.os).stop(*job, SESSION_ACTOR, &over.to_string(), now)?;
            return Err(over);
        }
        Ok(started)
    }

    fn start_with_room(
        &self,
        runner: &mut CheckRunner<'_>,
        name: &str,
        more_args: &[String],
        within: RoomWithin<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let Some((offered, run)) = self
            .ask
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
        let run = run.with_args(more_args);
        let span = tracing::info_span!(
            "start_job",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            job_name = name
        );
        let _entered = span.enter();
        self.still_open(runner.store)?;
        let prefix = SessionJobTag::of_offered(self.unit.id, self.attempt, self.effect, offered);
        let mut last_run = 0;
        let tagged = Jobs::new(runner.store, runner.os).tagged_from(&prefix)?;
        for job in tagged {
            let Some(tag) = job.tag.as_deref().and_then(SessionJobTag::parse) else {
                continue;
            };
            last_run = last_run.max(tag.run);
            if job.spec.command != run.command {
                continue;
            }
            let now = runner.clock.now();
            let job = Jobs::new(runner.store, runner.os).observe(job.id, now)?;
            if !job.state.is_final() && job.state != State::Stopping {
                return JobStart::of_running(runner, run.name, &job, unanswered);
            }
        }
        let tag = SessionJobTag {
            unit: self.unit.id,
            attempt: self.attempt,
            effect: self.effect,
            offered,
            run: within.numbered_after(last_run),
        };
        let patience = within.patience(runner.clock, &run);
        let launched = self.start_run(runner, &run, tag.to_string(), patience, RunIn::WorkTree)?;
        self.log_if_started(name, &launched);
        JobStart::of_launch(runner, run.name, launched)
    }

    pub fn job(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        wait: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobNow, Error> {
        let own = self.own_jobs(runner.store.sql()?)?;
        let Some(OwnJob { run, .. }) = own.iter().find(|own| own.job.id == id) else {
            return Err(Error::NotStartedBySession {
                job: id.0,
                started: job_list(&own.iter().map(|own| own.job.id).collect::<Vec<_>>()),
            });
        };
        let answer = follow_job(
            runner,
            run,
            id,
            (
                Budget::start(runner.clock, wait),
                AnswersAt::TheFirstFailure,
            ),
            unanswered,
        )?;
        tracing::info!(
            name: "job.looked_in_on",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            job = id.0,
            state = answer.state(),
            "job.looked_in_on"
        );
        Ok(answer)
    }
}

pub(crate) fn follow_job(
    runner: &mut CheckRunner<'_>,
    run: &Run,
    id: JobId,
    (budget, answers_at): (Budget, AnswersAt),
    unanswered: &mut Unanswered,
) -> Result<JobNow, Error> {
    loop {
        let now = runner.clock.now();
        let job = Jobs::new(runner.store, runner.os).observe(id, now)?;
        if job.state.is_final() {
            unanswered.looks_for_no_early_failure_of(id);
            return ended(runner.store, run, &job);
        }
        runner.jobs().refuse_one_under_another_runner(&job)?;
        let (clock, os) = (runner.clock, runner.os);
        let ran = unanswered.time_run((clock, os), &job);
        if job.state != State::Stopping && ran > run.time_limit {
            Jobs::new(runner.store, runner.os).stop_past_limit(
                id,
                SESSION_ACTOR,
                &past_its_limit(run.time_limit),
                run.time_limit,
                now,
            )?;
        }
        let left = budget.left(clock);
        let failed_so_far = unanswered.early_failure_of(&job, clock, (answers_at, left))?;
        if left.is_zero() || failed_so_far.is_some() {
            return Ok(JobNow::Running {
                name: run.name.clone(),
                job: id,
                of: JobOf::read(&job),
                since: job.launched_at,
                ran,
                time_limit: run.time_limit,
                output: job.spec.output.clone(),
                failed_so_far,
                output_tail: output_tail(&job.spec.output)?,
                goes: Box::new(HowItGoes::look(runner, &job, unanswered)?),
                may_be_waited_on: job.tag.as_deref().and_then(SessionJobTag::parse).is_some(),
            });
        }
        runner.clock.sleep(runner.poll.min(left));
    }
}

pub fn how_it_ended(store: &Store, job: &Job) -> Result<JobNow, Error> {
    ended(store, &run_as_recorded(store.sql()?, job)?, job)
}

fn ended(store: &Store, run: &Run, job: &Job) -> Result<JobNow, Error> {
    let (ending, stopped_past_limit) = ended_job(job, store)?;
    let ran = Ran {
        name: run.name.clone(),
        how: HowItRan::of(&ending.ended, stopped_past_limit, run.time_limit),
        output: job.spec.output.clone(),
        ms: run_ms(job),
        job: job.id.0,
    };
    Ok(JobNow::Ended {
        of: JobOf::read(job),
        ended_at: job.ended_at,
        output_tail: output_tail(&ran.output)?,
        what_failed: shown_to_a_session(ran.succeeded(), &ran.output)?,
        judged: verdict_of(&ending, stopped_past_limit, run.time_limit),
        why_stopped: why_stopped(store, job)?,
        ran,
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::may_start_limits_of;
    use crate::Error;

    fn session_row(input: &str, build: Option<&str>) -> (tempfile::TempDir, store::Store) {
        let dir = tempfile::tempdir().unwrap();
        let store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let conn = store.sql().unwrap();
        conn.execute(
            "INSERT INTO unit (title, state, created_at) VALUES ('a', 'queued', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 1, 0, 'session', ?1, 0, ?2)",
            params![input, build],
        )
        .unwrap();
        (dir, store)
    }

    const UNREAD_ASK: &str = r#"{"asks": "in a shape this build does not read", "may_start": [{"named": "serve", "time_limit": "PT20M"}]}"#;

    #[test]
    fn a_job_a_session_of_another_build_started_keeps_its_limit_though_the_session_does_not_read() {
        let this = os::Build::of(b"this");
        let other = os::Build::of(b"other");
        for began_by in [None, Some(other.hex()), Some(this.hex())] {
            let (_dir, store) = session_row(UNREAD_ASK, began_by);
            let limits =
                may_start_limits_of(store.sql().unwrap(), 1, &this.clone().into()).unwrap();
            let limits: Vec<_> = limits.iter().map(|limit| limit.time_limit).collect();
            assert_eq!(
                limits,
                [jiff::SignedDuration::from_mins(20)],
                "{began_by:?}"
            );
        }
        let unread_limit = r#"{"may_start": [{"time_limit": 20}]}"#;
        let (_dir, store) = session_row(unread_limit, Some(other.hex()));
        assert!(
            may_start_limits_of(store.sql().unwrap(), 1, &this.clone().into())
                .unwrap()
                .is_empty()
        );
        let (_dir, store) = session_row(unread_limit, Some(this.hex()));
        let refused = may_start_limits_of(store.sql().unwrap(), 1, &this.into());
        assert!(
            matches!(
                refused,
                Err(Error::Corrupt {
                    effect: 1,
                    column: "input",
                    ..
                })
            ),
            "{refused:?}"
        );
    }
}
