use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{
    Ending, Job, JobId, Jobs, MAX_ROOM_POLL, NoRoom, Policy, Request, TakesSlots, WaitForRoom,
};
use machines::Machine;
use machines::job::State;
use os::Os;
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{Unit, UnitId};

use crate::already_passed::{EarlierPass, OnFiles, already_passed};
use crate::check::{
    Judged, RunCheck, ending_of, fenced_verdict, limit_ms, memory_cap, output_tail, verdict_of,
};
use crate::clock::{Clock, Stopwatch};
use crate::command::Run;
use crate::early_failure::{AnswersAt, EarlyFailure, output_so_far};
use crate::entries::take_entries;
use crate::files_here::{a_commit_can_hold, files_as_they_stand};
use crate::finished_check::{FinishedCheck, Reuse};
use crate::git::Git;
use crate::how_it_goes::{HowItGoes, LastLook};
use crate::keyed::{
    Keyed, KeyedPlace, Unreplaced, Walls, checkouts_of, remove_place_tree, sandbox_of, writes_into,
};
use crate::review::ReviewStep;
use crate::session::{Ask, SessionStart, WF_ATTEMPT, WF_STATE_DIR, WF_UNIT, fresh_session_id};
use crate::session_build::{BuildsOfCalls, Ready};
use crate::session_time::CheckCall;
use crate::submit::Submitter;
use crate::unsteady::unsteady_among;
use crate::what_failed::shown_to_a_session;
use crate::work::CheckRunTag;
use crate::{DEFAULT_GIT_LIMIT, Error, JOBS_DIR, LANDER_HOLDER, Prepare, Repo, work_tree};

pub const TOOLS_SERVER: &str = "wf";
pub const SUBMIT_TOOL: &str = "submit";
pub const RUN_CHECK_TOOL: &str = "run_check";
pub const READ_INPUTS_TOOL: &str = "read_inputs";
pub const ASK_OWNER_TOOL: &str = "ask_owner";
pub const PAST_ANSWERS_TOOL: &str = "past_answers";
pub const START_JOB_TOOL: &str = "start_job";
pub const JOB_TOOL: &str = "job";
pub const GITHUB_READ_TOOL: &str = "github_read";
pub const NEW_TESTS_TOOL: &str = "new_tests";
pub const NEEDED_CHECKS_TOOL: &str = "needed_checks";
pub const FAILED_BEFORE_TOOL: &str = "failed_before";
pub const VERIFIED_TOOL: &str = "verified";
pub const REVIEW_TOOL: &str = "ask_review";
pub const HAND_OVER_TOOL: &str = "hand_over";
pub const DEV_SERVER_TOOL: &str = "dev_server";
pub const SESSION_ACTOR: &str = "session";
pub const DEFAULT_CHECK_WAIT: SignedDuration = SignedDuration::from_secs(540);
pub const MAX_CHECK_WAIT: SignedDuration = SignedDuration::from_secs(1200);
pub const RESTARTED: &str = "the session asked for a fresh run";
pub const SESSION_ENDED: &str = "the session that started it has ended";
pub const SESSION_SUBMITTED: &str = "the session that started it submitted";

pub fn served_name(tool: &str) -> String {
    format!("mcp__{TOOLS_SERVER}__{tool}")
}

pub fn all_served_tools() -> String {
    format!("mcp__{TOOLS_SERVER}")
}

pub fn past_its_limit(time_limit: SignedDuration) -> String {
    format!("ran past its limit of {time_limit:#}")
}

pub(crate) struct OwnTree {
    pub(crate) tree: PathBuf,
    pub(crate) sandbox: os::Sandbox,
}

pub(crate) enum RunIn {
    WorkTree,
    Copy(PathBuf),
    Fenced(OwnTree),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionScope {
    pub submitter: Submitter,
    pub may_ask_for_another_approach: bool,
    pub unit: Unit,
    pub attempt: u32,
    pub effect: i64,
    pub session: String,
    pub ask: Ask,
    pub workspace: PathBuf,
}

pub fn session_scope(
    store: &Store,
    state_dir: &Path,
    unit: UnitId,
    attempt: u32,
    effect: i64,
) -> Result<SessionScope, Error> {
    let found: Option<(String, String, Option<String>, Option<String>)> = store
        .sql()?
        .query_row(
            "SELECT kind, input, build, session_start FROM effect WHERE id = ?1 AND unit = ?2 AND attempt = ?3 AND kind IN ('session', 'review') AND result IS NULL",
            params![effect, unit.0, attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (kind, input, began_by, start) = found.ok_or(Error::MovedOn)?;
    let corrupt = || Error::Corrupt {
        effect,
        column: "input",
        value: input.clone(),
    };
    let submitter = Submitter::of_kind(&kind).ok_or_else(corrupt)?;
    let running = store::told_build(store.sql()?)?;
    let from_another_build = running
        .as_deref()
        .filter(|running| began_by.as_deref() != Some(*running));
    let refuse = |running: &str, why: String| Error::StepFromAnotherBuild {
        effect,
        began_by: crate::journal::began_by_in_words(began_by.as_deref()),
        build: os::Build::parse(running)
            .map_or_else(|| running.to_owned(), |build| build.to_string()),
        why,
    };
    let mut may_ask_for_another_approach = false;
    let read = match submitter {
        Submitter::Session => serde_json::from_str::<crate::session::Selected<Ask>>(&input)
            .map(|ask| (serde_json::to_value(&ask), ask.input)),
        Submitter::Review => serde_json::from_str::<crate::session::Selected<ReviewStep>>(&input)
            .map(|review| {
                may_ask_for_another_approach = review.input.ask.another_approach.is_some();
                (serde_json::to_value(&review), review.input.as_ask())
            }),
    };
    let ask = match (read, from_another_build) {
        (Ok((_, ask)), None) => ask,
        (Err(_), None) => return Err(corrupt()),
        (Err(error), Some(running)) => {
            return Err(refuse(running, format!("cannot read it ({error})")));
        }
        (Ok((reread, ask)), Some(running)) => {
            let written: serde_json::Value = serde_json::from_str(&input).map_err(|_| corrupt())?;
            let mut dropped = Vec::new();
            dropped_fields(&written, &reread.map_err(|_| corrupt())?, "", &mut dropped);
            if !dropped.is_empty() {
                return Err(refuse(
                    running,
                    format!("would read it without {}", dropped.join(", ")),
                ));
            }
            ask
        }
    };
    let start = match start {
        Some(start) => serde_json::from_str(&start).map_err(|_| Error::Corrupt {
            effect,
            column: "session_start",
            value: start,
        })?,
        None => SessionStart::Fresh {
            id: fresh_session_id(store.sessions_from(), effect),
        },
    };
    let session = start.session_id(ask.continues.as_ref()).to_owned();
    let unit = fence_step(store.sql()?, unit, attempt)?;
    let workspace = match unit.state {
        machines::unit::State::Landing => crate::landing_tree(state_dir, unit.id, attempt),
        _ => work_tree(state_dir, unit.id, attempt),
    };
    Ok(SessionScope {
        submitter,
        may_ask_for_another_approach,
        workspace,
        unit,
        attempt,
        effect,
        session,
        ask,
    })
}

fn dropped_fields(
    written: &serde_json::Value,
    read: &serde_json::Value,
    at: &str,
    dropped: &mut Vec<String>,
) {
    use serde_json::Value;
    match (written, read) {
        (Value::Object(written), Value::Object(read)) => {
            for (key, value) in written {
                let path = if at.is_empty() {
                    key.clone()
                } else {
                    format!("{at}.{key}")
                };
                match read.get(key) {
                    Some(kept) => dropped_fields(value, kept, &path, dropped),
                    None if value.is_null() => {}
                    None => dropped.push(path),
                }
            }
        }
        (Value::Array(written), Value::Array(read)) => {
            for (index, value) in written.iter().enumerate() {
                if let Some(kept) = read.get(index) {
                    dropped_fields(value, kept, &format!("{at}[{index}]"), dropped);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn fence_step(
    sql: &rusqlite::Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Unit, Error> {
    tracker::fence_attempt(sql, unit, attempt).map_err(|error| match error {
        tracker::Error::Stale { .. } | tracker::Error::NoSuchUnit(_) => Error::MovedOn,
        other => Error::Tracker(other),
    })
}

pub struct CheckRunner<'a> {
    pub store: &'a mut Store,
    pub inside_hold: Option<JobId>,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub state_dir: &'a Path,
    pub passed_env: &'a BTreeMap<String, String>,
    pub memory_reserve: u64,
    pub slot_limits: &'a BTreeMap<String, u32>,
    pub machine_file: Option<&'a Path>,
    pub stop_timeout: Duration,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub prepare: Option<Prepare>,
    pub max_attempts: u32,
}

impl CheckRunner<'_> {
    pub(crate) fn jobs(&mut self) -> Jobs<'_> {
        Jobs::new(self.store, self.os)
    }

    pub(crate) fn stop_to_restart(&mut self, job: JobId) -> Result<(), Error> {
        self.stop_since(job, RESTARTED)
    }

    pub(crate) fn stop_since(&mut self, job: JobId, why: &str) -> Result<(), Error> {
        let now = self.clock.now();
        self.jobs()
            .stop_within_reach(job, SESSION_ACTOR, why, now)?;
        Ok(())
    }

    fn admitting(&mut self, request: &Request) -> Jobs<'_> {
        let policy = Policy {
            memory_reserve: self.memory_reserve,
            slots: self.slot_limits.clone(),
            machine_file: self.machine_file.map(Path::to_path_buf),
            ..Policy::default()
        };
        let takes_slots = self
            .inside_hold
            .map_or(TakesSlots::WhileItRuns, TakesSlots::InsideHold);
        Jobs::new(self.store, self.os)
            .with_policy(policy)
            .taking_slots(takes_slots)
            .with_own_tmpdir(crate::needs_own_tmpdir(request))
    }

    pub(crate) fn launch_within<'p>(
        &mut self,
        request: &Request,
        patience: impl Into<Patience<'p>>,
        still_wanted: impl Fn(&Store) -> Result<(), Error>,
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        let launched =
            self.launch_holding(request, patience, |runner| still_wanted(runner.store))?;
        Ok(launched.map(|(job, ())| job))
    }

    pub(crate) fn launch_holding<'p, Held>(
        &mut self,
        request: &Request,
        patience: impl Into<Patience<'p>>,
        mut ready: impl FnMut(&mut CheckRunner<'_>) -> Result<Held, Error>,
    ) -> Result<Result<(Job, Held), Box<NoRoom>>, Error> {
        let Patience { budget, later } = patience.into();
        if budget.of.is_zero() && later.is_none() {
            let held = ready(self)?;
            let now = self.clock.now();
            return match self.admitting(request).launch(request, SESSION_ACTOR, now) {
                Ok(job) => Ok(Ok((job, held))),
                Err(jobs::Error::NoRoom(no_room)) if !no_room.room.disk.refuses() => {
                    Ok(Err(no_room))
                }
                Err(other) => Err(other.into()),
            };
        }
        let mut wait = match later {
            Some(later) => WaitForRoom::unless(later.withdrawn),
            None => WaitForRoom::new(),
        };
        loop {
            let held = match ready(self) {
                Ok(held) => held,
                Err(error) => {
                    wait.leave(&error.to_string(), self.clock.now());
                    return Err(error);
                }
            };
            let now = self.clock.now();
            let launched =
                self.admitting(request)
                    .launch_or_wait(request, SESSION_ACTOR, &mut wait, now);
            match launched {
                Ok(job) => return Ok(Ok((job, held))),
                Err(jobs::Error::NoRoom(no_room)) => {
                    if no_room.room.disk.refuses() {
                        wait.leave(&no_room.to_string(), self.clock.now());
                        return Err(jobs::Error::NoRoom(no_room).into());
                    }
                    if self.clock.is_called_off() {
                        wait.leave(CALLED_OFF, self.clock.now());
                        return Ok(Err(no_room));
                    }
                    drop(held);
                    if let Some(later) = later {
                        (later.hears_no_room)(&no_room);
                    }
                    let left = budget.left(self.clock);
                    if left.is_zero() {
                        let (why, now) = (no_room_within(budget.of), self.clock.now());
                        match later {
                            Some(_) => wait.leave(&why, now),
                            None => wait.leave_until_its_caller_asks_again(&why, now),
                        }
                        return Ok(Err(no_room));
                    }
                    let poll = wait.asks_again_in(self.room_poll.min(MAX_ROOM_POLL));
                    self.clock.sleep(poll.min(left));
                }
                Err(other) => return Err(other.into()),
            }
        }
    }
}

const CALLED_OFF: &str = "its caller was told to stop waiting";

pub(crate) fn not_begun_meanwhile(store: &Store, tag: &str) -> Result<(), Error> {
    let begun = jobs::jobs_tagged_from(store.sql()?, tag)?
        .into_iter()
        .any(|job| job.tag.as_deref() == Some(tag));
    match begun {
        true => Err(Error::BegunMeanwhile),
        false => Ok(()),
    }
}

pub(crate) fn unless_begun_meanwhile<T>(
    mut begin: impl FnMut() -> Result<T, Error>,
) -> Result<T, Error> {
    loop {
        match begin() {
            Err(Error::BegunMeanwhile) => {}
            answered => return answered,
        }
    }
}

pub fn no_room_within(patience: SignedDuration) -> String {
    format!("no room within the {patience:#} its caller waits")
}

#[derive(Debug, Clone, Default)]
pub struct Unanswered(Arc<Mutex<Followed>>);

#[derive(Debug, Default, PartialEq, Eq)]
struct Followed {
    open: BTreeSet<JobId>,
    ran: BTreeMap<JobId, Stopwatch>,
    looks: BTreeMap<JobId, LastLook>,
    early_failures: BTreeMap<JobId, EarlyFailure>,
    builds: BuildsOfCalls,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget {
    spent: Stopwatch,
    of: SignedDuration,
}

#[derive(Clone, Copy)]
pub struct StartsLater<'p> {
    pub asked_at: Timestamp,
    pub numbered_after: &'p dyn Fn(u32) -> u32,
    pub hears_no_room: &'p dyn Fn(&NoRoom),
    pub withdrawn: &'p dyn Fn() -> Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct Patience<'p> {
    budget: Budget,
    later: Option<&'p StartsLater<'p>>,
}

impl From<Budget> for Patience<'_> {
    fn from(budget: Budget) -> Self {
        Patience {
            budget,
            later: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RoomWithin<'p> {
    TheCall(SignedDuration),
    TheJobsLimit(&'p StartsLater<'p>),
}

impl<'p> RoomWithin<'p> {
    pub(crate) fn numbered_after(&self, last_run: u32) -> u32 {
        match self {
            RoomWithin::TheCall(_) => last_run + 1,
            RoomWithin::TheJobsLimit(later) => (later.numbered_after)(last_run),
        }
    }

    pub(crate) fn patience(&self, clock: &dyn Clock, run: &Run) -> Patience<'p> {
        match self {
            RoomWithin::TheCall(within) => Budget::start(clock, *within).into(),
            RoomWithin::TheJobsLimit(later) => Patience {
                budget: Budget {
                    spent: Stopwatch::since(clock, later.asked_at),
                    of: run.time_limit,
                },
                later: Some(later),
            },
        }
    }
}

impl Budget {
    pub(crate) fn start(clock: &dyn Clock, of: SignedDuration) -> Budget {
        Budget {
            spent: Stopwatch::start(clock),
            of,
        }
    }

    pub(crate) fn left(&self, clock: &dyn Clock) -> SignedDuration {
        if clock.is_called_off() {
            return SignedDuration::ZERO;
        }
        self.of
            .saturating_sub(self.spent.elapsed(clock))
            .max(SignedDuration::ZERO)
    }
}

impl Unanswered {
    pub fn new() -> Unanswered {
        Unanswered::default()
    }

    fn lock(&self) -> MutexGuard<'_, Followed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn forget(&self, job: JobId) {
        let mut followed = self.lock();
        followed.open.remove(&job);
        followed.ran.remove(&job);
        followed.looks.remove(&job);
        followed.early_failures.remove(&job);
    }

    pub(crate) fn early_failure_of(
        &self,
        job: &Job,
        clock: &dyn Clock,
        (answers_at, left): (AnswersAt, SignedDuration),
    ) -> Result<Option<String>, Error> {
        if answers_at == AnswersAt::TheEnd || job.state == State::Stopping {
            return Ok(None);
        }
        self.lock()
            .early_failures
            .entry(job.id)
            .or_insert_with(|| EarlyFailure::start(clock))
            .find_to_tell(&job.spec.output, clock, left.is_zero())
    }

    pub(crate) fn looks_for_no_early_failure_of(&self, job: JobId) {
        self.lock().early_failures.remove(&job);
    }

    pub fn has_a_check_under_way(&self) -> bool {
        !self.lock().open.is_empty()
    }

    pub fn follows_nothing(&self) -> bool {
        *self.lock() == Followed::default()
    }

    pub(crate) fn with_builds<T>(&self, change: impl FnOnce(&mut BuildsOfCalls) -> T) -> T {
        change(&mut self.lock().builds)
    }

    fn is_open(&self, check_run: JobId) -> bool {
        self.lock().open.contains(&check_run)
    }

    fn opens(&self, check_run: JobId) {
        self.lock().open.insert(check_run);
    }

    fn closes(&self, check_run: JobId) {
        let mut followed = self.lock();
        followed.open.remove(&check_run);
        followed.ran.remove(&check_run);
    }

    pub(crate) fn times_no_more(&self, job: JobId) {
        self.lock().ran.remove(&job);
    }

    pub(crate) fn time_run(
        &self,
        (clock, os): (&dyn Clock, &dyn os::Os),
        job: &Job,
    ) -> SignedDuration {
        self.lock()
            .ran
            .entry(job.id)
            .or_insert_with(|| Stopwatch::of_a_job(clock, os, job))
            .elapsed(clock)
    }

    pub(crate) fn last_look_at(&self, job: JobId) -> Option<LastLook> {
        self.lock().looks.remove(&job)
    }

    pub(crate) fn looked_at(&self, job: JobId, look: LastLook) {
        self.lock().looks.insert(job, look);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Restart {
    #[default]
    WhenFilesChanged,
    Never,
    Always,
}

impl From<Option<bool>> for Restart {
    fn from(said: Option<bool>) -> Restart {
        match said {
            None => Restart::WhenFilesChanged,
            Some(false) => Restart::Never,
            Some(true) => Restart::Always,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAsk {
    pub check: String,
    pub wait: SignedDuration,
    pub restart: Restart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRun {
    AlreadyPassed {
        check: String,
        earlier: EarlierPass,
    },
    Ended(FinishedCheck),
    Running {
        check: String,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
        failed_so_far: Option<String>,
        output_tail: String,
        goes: Box<HowItGoes>,
    },
    WaitingForRoom {
        check: String,
        no_room: Box<NoRoom>,
    },
    WaitingForKept {
        check: String,
        job: JobId,
        kept: PathBuf,
    },
    Building {
        check: String,
        build: String,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
        output_tail: String,
        goes: Box<HowItGoes>,
    },
    WaitingForBuild {
        check: String,
        build: String,
        by: crate::session_build::WrittenBy,
    },
    WaitingForBuildPlace {
        check: String,
        build: String,
    },
    NotRun {
        check: String,
        why: String,
    },
}

fn whole_seconds(duration: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(duration.as_secs())
}

impl CheckRun {
    pub fn in_words(&self) -> String {
        match self {
            CheckRun::AlreadyPassed { check, earlier } => format!(
                "the check {check} was not run: {}. To check a change, edit first, then call run_check again. To run it on these files anyway, call run_check with restart. The gate may still run it after you submit.",
                earlier.in_words()
            ),
            CheckRun::Ended(finished) => finished.in_words(),
            CheckRun::Running {
                check,
                since,
                ran,
                time_limit,
                job,
                output,
                failed_so_far,
                output_tail,
                goes,
            } => format!(
                "the check {check} is still running: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}. Call run_check with the same check to keep waiting for this run; do not poll it with sleep in Bash. Full output for job {job} is in {}. {} {}",
                whole_seconds(*ran),
                output.display(),
                goes.in_words(),
                output_so_far(failed_so_far.as_deref(), output_tail)
            ),
            CheckRun::WaitingForRoom { check, no_room } => format!(
                "the check {check} has not started: {no_room}. Call run_check with the same check to keep waiting. A check that is also in the gate is run there after you submit, where waiting costs this session nothing."
            ),
            CheckRun::WaitingForKept { check, job, kept } => format!(
                "the check {check} has not started: job {job} still writes its kept folder {}, and files are dated against that folder only once no run is writing it. Call run_check with the same check to keep waiting.",
                kept.display()
            ),
            CheckRun::Building {
                check,
                build,
                since,
                ran,
                time_limit,
                job,
                output,
                output_tail,
                goes,
            } => format!(
                "the check {check} has not started: the build {build} it uses is still running: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}. Call run_check with the same check to keep waiting for the build {build}; do not poll it with sleep in Bash. Full output for job {job} is in {}. {} Its output so far ends:\n{output_tail}",
                whole_seconds(*ran),
                output.display(),
                goes.in_words()
            ),
            CheckRun::WaitingForBuild { check, build, by } => format!(
                "the check {check} has not started: the build {build} it uses is being built by {by} for another step, and one key is built once. Call run_check with the same check to keep waiting."
            ),
            CheckRun::WaitingForBuildPlace { check, build } => format!(
                "the check {check} has not started: the builds of this session start one at a time, and another call has yet to start the build {build}. Call run_check with the same check to keep waiting."
            ),
            CheckRun::NotRun { check, why } => {
                format!("the check {check} gave no verdict and did not run: {why}")
            }
        }
    }

    pub fn verdict(&self) -> &'static str {
        match self {
            CheckRun::AlreadyPassed { .. } => "already_passed",
            CheckRun::Ended(finished) => finished.judged.name(),
            CheckRun::Running { .. } => "running",
            CheckRun::Building { .. } => "building",
            CheckRun::WaitingForRoom { .. } => "waiting_for_room",
            CheckRun::WaitingForKept { .. } => "waiting_for_kept",
            CheckRun::WaitingForBuild { .. } => "waiting_for_build",
            CheckRun::WaitingForBuildPlace { .. } => "waiting_for_build_place",
            CheckRun::NotRun { .. } => "no_verdict",
        }
    }
}

impl SessionScope {
    pub fn check_names(&self) -> Vec<&str> {
        self.ask
            .may_run
            .iter()
            .map(|check| check.name.as_str())
            .collect()
    }

    pub fn own_changes_start(&self, remote: &str, branch: &str) -> Result<String, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let head = git.head(&self.workspace)?;
        let repo = Repo {
            root: self.workspace.clone(),
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            fork: None,
            commits: crate::Commits::Wf,
        };
        Ok(repo.own_changes_start_with(&git, &head, &head)?)
    }

    pub fn run_check(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        unanswered: &mut Unanswered,
    ) -> Result<CheckRun, Error> {
        let Some((index, check)) = self
            .ask
            .may_run
            .iter()
            .enumerate()
            .find(|(_, check)| check.name == ask.check)
        else {
            return Err(Error::NotMayRun {
                name: ask.check.clone(),
                names: self.check_names().join(", "),
            });
        };
        let span = tracing::info_span!(
            "try_check",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check = check.name
        );
        let _entered = span.enter();
        let call = CheckCall::begin(runner.store, self.effect, ask.wait, runner.clock.now())?;
        let budget = Budget::start(runner.clock, ask.wait);
        let answer = unless_begun_meanwhile(|| {
            self.run_or_follow(runner, (index, check), (ask, budget), unanswered)
        });
        call.end(runner.store, runner.clock.now());
        answer
    }

    fn run_or_follow(
        &self,
        runner: &mut CheckRunner<'_>,
        (index, check): (usize, &RunCheck),
        (ask, budget): (&RunAsk, Budget),
        unanswered: &mut Unanswered,
    ) -> Result<CheckRun, Error> {
        let restart = ask.restart == Restart::Always;
        let prefix = CheckRunTag::of_check(self.unit.id, self.attempt, self.effect, index);
        let mut last_run = 0;
        let mut latest: Option<Job> = None;
        let mut in_flight: Option<Job> = None;
        for job in runner.jobs().tagged_from(&prefix)? {
            let Some(tag) = job.tag.as_deref().and_then(CheckRunTag::parse) else {
                continue;
            };
            let now = runner.clock.now();
            let job = runner.jobs().observe(job.id, now)?;
            if !job.state.is_final() && job.state != State::Stopping {
                in_flight = Some(job.clone());
            }
            if tag.run >= last_run {
                last_run = tag.run;
                latest = Some(job);
            }
        }
        if !restart
            && in_flight.is_none()
            && let Some(job) = latest
            && unanswered.is_open(job.id)
        {
            let answer = follow(runner, check, job.id, budget, unanswered)?;
            let answer = self.ended_on_tree(runner, check, answer)?;
            return Ok(self.answered(answer, unanswered));
        }
        let job = match in_flight {
            Some(job) if !restart => {
                tracing::info!(
                    name: "check.run_attached",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    effect = self.effect,
                    check = check.name,
                    job = job.id.0,
                    "check.run_attached"
                );
                job
            }
            found => {
                if let Some(job) = found {
                    runner.stop_to_restart(job.id)?;
                    unanswered.closes(job.id);
                }
                let tag = CheckRunTag {
                    unit: self.unit.id,
                    attempt: self.attempt,
                    effect: self.effect,
                    check: index,
                    run: last_run + 1,
                };
                let started_on = match &check.keyed {
                    Some(_) => None,
                    None => self.tree_if_read(&tag.to_string()),
                };
                if !restart
                    && let Some(tree) = &started_on
                    && let Some(earlier) = already_passed(runner.store, check, OnFiles::Here(tree))?
                {
                    self.still_open(runner.store)?;
                    return Ok(self.answered(
                        CheckRun::AlreadyPassed {
                            check: check.name.clone(),
                            earlier,
                        },
                        unanswered,
                    ));
                }
                let placed = match self.builds_for(runner, check, budget, unanswered)? {
                    Ready::Placed(placed) => placed,
                    Ready::Answer(answer) => return Ok(self.answered(*answer, unanswered)),
                };
                let run_in = match &check.keyed {
                    Some(keyed) => {
                        let place = self.keyed_place(runner, &tag);
                        let tree = resolve(place.tree())?;
                        let kept = resolve(place.kept().to_path_buf())?;
                        if let Some(still) =
                            runs_not_ended(runner, &prefix, (&tree, &kept), budget)?
                        {
                            let ours = still
                                .tag
                                .as_deref()
                                .is_some_and(|tag| tag.starts_with(&prefix));
                            let answer = if ours {
                                running(runner, check, &still, None, unanswered)?
                            } else {
                                CheckRun::WaitingForKept {
                                    check: check.name.clone(),
                                    job: still.id,
                                    kept,
                                }
                            };
                            let answer = self.answered(answer, unanswered);
                            unanswered.closes(still.id);
                            return Ok(answer);
                        }
                        match self.keyed_tree(runner, &place, keyed, &placed, &tag.to_string())? {
                            Ok(own) => RunIn::Fenced(own),
                            Err(why) => {
                                return Ok(self.answered(
                                    CheckRun::NotRun {
                                        check: check.name.clone(),
                                        why,
                                    },
                                    unanswered,
                                ));
                            }
                        }
                    }
                    None => RunIn::WorkTree,
                };
                match self.start_run(runner, &Run::from(check), tag.to_string(), budget, run_in)? {
                    Ok(job) => {
                        if let Some(started_on) = started_on {
                            runner.store.sql()?.execute(
                                "INSERT INTO session_check_tree (job, unit, check_name, command, time_limit_ms, memory_max, started_on) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                                params![
                                    job.id.0,
                                    self.unit.id.0,
                                    check.name,
                                    serde_json::to_string(&check.command)?,
                                    limit_ms(check.time_limit),
                                    memory_cap(check.memory_max),
                                    started_on
                                ],
                            )?;
                        }
                        job
                    }
                    Err(no_room) => {
                        return Ok(self.answered(
                            CheckRun::WaitingForRoom {
                                check: check.name.clone(),
                                no_room,
                            },
                            unanswered,
                        ));
                    }
                }
            }
        };
        let answer = follow(runner, check, job.id, budget, unanswered)?;
        let answer = self.ended_on_tree(runner, check, answer)?;
        Ok(self.answered(answer, unanswered))
    }

    fn tree_if_read(&self, run: &str) -> Option<String> {
        match files_as_they_stand(&self.workspace, run) {
            Ok(tree) => Some(tree),
            Err(error) => {
                tracing::warn!(
                    name: "check.tree_unread",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    effect = self.effect,
                    why = %error,
                    "check.tree_unread"
                );
                None
            }
        }
    }

    fn record_pass_on(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &str,
        job: JobId,
        started_on: &str,
    ) -> Result<Reuse, Error> {
        let Some(passed_on) = self.tree_if_read(&format!("pass-{}", job.0)) else {
            return Ok(Reuse::AdvisoryOnly);
        };
        runner.store.sql()?.execute(
            "UPDATE session_check_tree SET passed_on = ?1 WHERE job = ?2 AND started_on = ?1 AND passed_on IS NULL",
            params![passed_on, job.0],
        )?;
        let reuse = if passed_on != started_on {
            Reuse::AdvisoryOnly
        } else if a_commit_can_hold(&passed_on) {
            Reuse::ByTheGate
        } else {
            Reuse::ByNoGateWithSubmodulesEdited
        };
        tracing::info!(
            name: "check.passed_on_tree",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check,
            job = job.0,
            started_on,
            passed_on,
            gate_takes_it = reuse == Reuse::ByTheGate,
            "check.passed_on_tree"
        );
        Ok(reuse)
    }

    fn record_failure_on(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &str,
        job: JobId,
        started_on: &str,
    ) -> Result<(), Error> {
        let Some(failed_on) = self.tree_if_read(&format!("fail-{}", job.0)) else {
            return Ok(());
        };
        runner.store.sql()?.execute(
            "UPDATE session_check_tree SET failed_on = ?1 WHERE job = ?2 AND started_on = ?1 AND failed_on IS NULL",
            params![failed_on, job.0],
        )?;
        tracing::info!(
            name: "check.failed_on_tree",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check,
            job = job.0,
            started_on,
            failed_on,
            "check.failed_on_tree"
        );
        Ok(())
    }

    fn ended_on_tree(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &RunCheck,
        answer: CheckRun,
    ) -> Result<CheckRun, Error> {
        let mut finished = match answer {
            CheckRun::Ended(finished) if !matches!(finished.judged, Judged::NoVerdict { .. }) => {
                finished
            }
            other => return Ok(other),
        };
        let passed = finished.judged == Judged::Pass;
        let started_on: Option<String> = runner
            .store
            .sql()?
            .query_row(
                "SELECT started_on FROM session_check_tree WHERE job = ?1",
                params![finished.job.0],
                |row| row.get(0),
            )
            .optional()?;
        if let (Some(started_on), None) = (started_on, &check.keyed) {
            if passed {
                finished.reuse = Some(self.record_pass_on(
                    runner,
                    &finished.check,
                    finished.job,
                    &started_on,
                )?);
            } else {
                self.record_failure_on(runner, &finished.check, finished.job, &started_on)?;
            }
        }
        finished.unsteady = unsteady_among(
            runner.store,
            check,
            &finished.judged,
            &finished.output,
            None,
        );
        Ok(CheckRun::Ended(finished))
    }

    fn answered(&self, answer: CheckRun, unanswered: &mut Unanswered) -> CheckRun {
        match &answer {
            CheckRun::Running { job, .. } => {
                unanswered.opens(*job);
            }
            CheckRun::Ended(finished) => {
                unanswered.closes(finished.job);
            }
            CheckRun::AlreadyPassed { .. }
            | CheckRun::WaitingForRoom { .. }
            | CheckRun::WaitingForKept { .. }
            | CheckRun::Building { .. }
            | CheckRun::WaitingForBuild { .. }
            | CheckRun::WaitingForBuildPlace { .. }
            | CheckRun::NotRun { .. } => {}
        }
        let job = match &answer {
            CheckRun::Ended(finished) => Some(finished.job.0),
            CheckRun::Running { job, .. } | CheckRun::Building { job, .. } => Some(job.0),
            CheckRun::AlreadyPassed { earlier, .. } => earlier.job.map(|job| job.0),
            CheckRun::WaitingForBuild { by, .. } => by.job().map(|job| job.0),
            CheckRun::WaitingForRoom { .. }
            | CheckRun::WaitingForKept { .. }
            | CheckRun::WaitingForBuildPlace { .. }
            | CheckRun::NotRun { .. } => None,
        };
        let check = match &answer {
            CheckRun::Ended(finished) => finished.check.clone(),
            CheckRun::AlreadyPassed { check, .. }
            | CheckRun::Running { check, .. }
            | CheckRun::WaitingForRoom { check, .. }
            | CheckRun::WaitingForKept { check, .. }
            | CheckRun::Building { check, .. }
            | CheckRun::WaitingForBuild { check, .. }
            | CheckRun::WaitingForBuildPlace { check, .. }
            | CheckRun::NotRun { check, .. } => check.clone(),
        };
        tracing::info!(
            name: "check.tried",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check,
            job,
            verdict = answer.verdict(),
            "check.tried"
        );
        answer
    }

    pub(crate) fn still_open(&self, store: &Store) -> Result<(), Error> {
        let open: Option<i64> = store
            .sql()?
            .query_row(
                "SELECT id FROM effect WHERE id = ?1 AND kind IN ('session', 'review') AND result IS NULL",
                params![self.effect],
                |row| row.get(0),
            )
            .optional()?;
        open.ok_or(Error::MovedOn)?;
        fence_step(store.sql()?, self.unit.id, self.attempt)?;
        Ok(())
    }

    pub(crate) fn still_open_and_not_submitted(&self, store: &Store) -> Result<(), Error> {
        self.still_open(store)?;
        let submitted: bool = store.sql()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM submission WHERE effect = ?1)",
            params![self.effect],
            |row| row.get(0),
        )?;
        match submitted {
            true => Err(Error::SubmittedMeanwhile),
            false => Ok(()),
        }
    }

    fn keyed_place(&self, runner: &CheckRunner<'_>, tag: &CheckRunTag) -> KeyedPlace {
        let holder = self.unit.holder.as_deref().unwrap_or(LANDER_HOLDER);
        KeyedPlace::of(runner.state_dir, &session_place_name(tag), holder)
    }

    fn keyed_tree(
        &self,
        runner: &CheckRunner<'_>,
        place: &KeyedPlace,
        keyed: &Keyed,
        placed: &[(String, String)],
        made_for: &str,
    ) -> Result<Result<OwnTree, String>, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let kept = resolve(place.kept().to_path_buf())?;
        let tree = resolve(place.tree())?;
        let sandbox = sandbox_of(
            keyed,
            &Walls {
                state_dir: runner.state_dir,
                checkouts: &checkouts_of(&git, runner.state_dir, &self.workspace)?,
                tree: &tree,
                kept: &kept,
            },
        )
        .map_err(|why| Error::CannotFence { why })?;
        let unreplaced = Unreplaced(git);
        let selected = place.select_as_it_stands(&unreplaced, &self.workspace, keyed)?;
        let now = runner.clock.now();
        let uses: Vec<(&str, &str)> = placed
            .iter()
            .map(|(name, key)| (name.as_str(), key.as_str()))
            .collect();
        let store: &Store = runner.store;
        let state_dir = runner.state_dir;
        let tree = match place.check_out_with(
            &unreplaced,
            &self.workspace,
            &selected,
            made_for,
            |tree, held| {
                take_entries(store, state_dir, &uses, held, tree, now).map_err(Error::from)
            },
            now,
        )? {
            Ok(tree) => tree,
            Err(why) => {
                place.remove_tree()?;
                return Ok(Err(why));
            }
        };
        self.prepared(runner, &tree, &kept)?;
        Ok(Ok(OwnTree { tree, sandbox }))
    }

    pub(crate) fn start_run<'p>(
        &self,
        runner: &mut CheckRunner<'_>,
        run: &Run,
        tag: String,
        patience: impl Into<Patience<'p>>,
        run_in: RunIn,
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        self.start_run_if(runner, run, tag, (patience, |_: &Store| Ok(())), run_in)
    }

    pub(crate) fn start_run_if<'p>(
        &self,
        runner: &mut CheckRunner<'_>,
        run: &Run,
        tag: String,
        (patience, still_wanted): (
            impl Into<Patience<'p>>,
            impl Fn(&Store) -> Result<(), Error>,
        ),
        run_in: RunIn,
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        let output_dir = runner.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
            what: "create",
            path: output_dir.clone(),
            source,
        })?;
        let mut env = runner.passed_env.clone();
        if !matches!(run_in, RunIn::Fenced(_)) {
            env.extend([
                (
                    String::from(WF_STATE_DIR),
                    runner.state_dir.to_string_lossy().into_owned(),
                ),
                (String::from(WF_UNIT), self.unit.id.to_string()),
                (String::from(WF_ATTEMPT), self.attempt.to_string()),
            ]);
        }
        let (dir, sandbox) = match run_in {
            RunIn::WorkTree => (self.workspace.clone(), None),
            RunIn::Copy(tree) => (tree, None),
            RunIn::Fenced(own) => (own.tree, Some(own.sandbox)),
        };
        let request = Request {
            merge_check: false,
            sandbox,
            command: run.command.clone(),
            dir,
            env,
            output_dir,
            memory_max: run.memory_max,
            memory_needed: run.memory_needed,
            slots: run.slots.clone(),
            stop_timeout: runner.stop_timeout,
            time_limit: Some(run.time_limit),
            tag: Some(tag.clone()),
        };
        let patience = patience.into();
        runner.launch_within(&request, patience, |store| {
            still_wanted(store)?;
            not_begun_meanwhile(store, &tag)?;
            match patience.later {
                Some(_) => self.still_open_and_not_submitted(store),
                None => self.still_open(store),
            }
        })
    }
}

fn follow(
    runner: &mut CheckRunner<'_>,
    check: &RunCheck,
    id: JobId,
    budget: Budget,
    unanswered: &mut Unanswered,
) -> Result<CheckRun, Error> {
    loop {
        let now = runner.clock.now();
        let job = runner.jobs().observe(id, now)?;
        if job.state.is_final() {
            unanswered.looks_for_no_early_failure_of(id);
            return ended(runner, check, &job);
        }
        runner.jobs().refuse_one_under_another_runner(&job)?;
        let (clock, os) = (runner.clock, runner.os);
        let ran = unanswered.time_run((clock, os), &job);
        if job.state != State::Stopping && ran > check.time_limit {
            runner.jobs().stop_past_limit(
                id,
                SESSION_ACTOR,
                &past_its_limit(check.time_limit),
                check.time_limit,
                now,
            )?;
        }
        let left = budget.left(clock);
        let asked = (AnswersAt::TheFirstFailure, left);
        let failed_so_far = unanswered.early_failure_of(&job, clock, asked)?;
        if left.is_zero() || failed_so_far.is_some() {
            return running(runner, check, &job, failed_so_far, unanswered);
        }
        runner.clock.sleep(runner.poll.min(left));
    }
}

fn running(
    runner: &mut CheckRunner<'_>,
    check: &RunCheck,
    job: &Job,
    failed_so_far: Option<String>,
    unanswered: &mut Unanswered,
) -> Result<CheckRun, Error> {
    let (clock, os) = (runner.clock, runner.os);
    let ran = unanswered.time_run((clock, os), job);
    Ok(CheckRun::Running {
        check: check.name.clone(),
        job: job.id,
        since: job.launched_at,
        ran,
        time_limit: check.time_limit,
        output: job.spec.output.clone(),
        failed_so_far,
        output_tail: output_tail(&job.spec.output)?,
        goes: Box::new(HowItGoes::look(runner, job, unanswered)?),
    })
}

pub(crate) fn resolve(path: PathBuf) -> Result<PathBuf, Error> {
    std::path::absolute(&path).map_err(|source| Error::Io {
        what: "resolve",
        path,
        source,
    })
}

pub(crate) fn runs_not_ended(
    runner: &mut CheckRunner<'_>,
    prefix: &str,
    (tree, kept): (&Path, &Path),
    budget: Budget,
) -> Result<Option<Job>, Error> {
    loop {
        let mut not_ended = None;
        for job in runner.jobs().list(None)? {
            let ours = job
                .tag
                .as_deref()
                .is_some_and(|tag| tag.starts_with(prefix));
            if job.state.is_final() || !(ours || writes_into(&job.spec, tree, kept)) {
                continue;
            }
            let now = runner.clock.now();
            let job = runner.jobs().observe(job.id, now)?;
            if !job.state.is_final() {
                runner.jobs().refuse_one_under_another_runner(&job)?;
                not_ended = Some(job);
            }
        }
        let Some(job) = not_ended else {
            return Ok(None);
        };
        let left = budget.left(runner.clock);
        if left.is_zero() {
            return Ok(Some(job));
        }
        runner.clock.sleep(runner.poll.min(left));
    }
}

pub(crate) const SESSION_PLACE: &str = "session-";

fn session_place_name(tag: &CheckRunTag) -> String {
    format!(
        "{SESSION_PLACE}{}",
        CheckRunTag::of_check(tag.unit, tag.attempt, tag.effect, tag.check)
    )
}

pub(crate) fn session_place_of(name: &str) -> Option<CheckRunTag> {
    CheckRunTag::parse(&format!("{}0", name.strip_prefix(SESSION_PLACE)?))
}

fn ended(runner: &mut CheckRunner<'_>, check: &RunCheck, job: &Job) -> Result<CheckRun, Error> {
    let (ending, stopped_past_limit) = ended_job(job, runner.store)?;
    if check.keyed.is_some()
        && let Some(tag) = job.tag.as_deref().and_then(CheckRunTag::parse)
        && let Err(error) = remove_place_tree(runner.state_dir, &session_place_name(&tag))
    {
        tracing::warn!(name: "check.tree_kept", unit = tag.unit.0, attempt = tag.attempt, effect = tag.effect, why = %error, "check.tree_kept");
    }
    let judged = verdict_of(&ending, stopped_past_limit, check.time_limit);
    let judged = match check.keyed {
        Some(_) => fenced_verdict(&job.spec, &ending.ended, judged)?,
        None => judged,
    };
    let (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
    Ok(CheckRun::Ended(FinishedCheck {
        check: check.name.clone(),
        target: None,
        job: job.id,
        what_failed: shown_to_a_session(judged == Judged::Pass, &job.spec.output)?,
        unsteady: Vec::new(),
        judged,
        ran: job.ran().unwrap_or_default(),
        output: job.spec.output.clone(),
        output_tail: output_tail(&job.spec.output)?,
        tests_ran,
        reuse: Some(Reuse::AdvisoryOnly),
        changed_since: None,
        fix: None,
        shared: None,
    }))
}

pub(crate) fn ended_job(job: &Job, store: &Store) -> Result<(Ending, bool), Error> {
    let stopped_past_limit = jobs::stopped_past_limit(store.sql()?, job.id)?.is_some();
    Ok((ending_of(job), stopped_past_limit))
}

pub(crate) fn live_check_runs(
    jobs: &mut Jobs<'_>,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    now: Timestamp,
) -> Result<Vec<(CheckRunTag, Job)>, Error> {
    let mut live = Vec::new();
    for job in jobs.tagged_from(&CheckRunTag::of_session(unit, attempt, effect))? {
        let Some(tag) = job.tag.as_deref().and_then(CheckRunTag::parse) else {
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

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{Budget, TOOLS_SERVER, all_served_tools, served_name};
    use crate::clock::VirtualClock;

    #[test]
    fn a_spent_budget_has_nothing_left_never_less() {
        let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
        let budget = Budget::start(&clock, SignedDuration::ZERO);
        clock.advance(SignedDuration::from_millis(3));
        assert!(budget.left(&clock).is_zero());
        let budget = Budget::start(&clock, SignedDuration::from_secs(10));
        clock.advance(SignedDuration::from_secs(4));
        assert_eq!(budget.left(&clock), SignedDuration::from_secs(6));
    }

    #[test]
    fn a_served_tool_is_named_as_claude_code_names_an_mcp_servers_tool() {
        assert_eq!(TOOLS_SERVER, "wf");
        assert_eq!(served_name("submit"), "mcp__wf__submit");
        assert_eq!(all_served_tools(), "mcp__wf");
    }
}
