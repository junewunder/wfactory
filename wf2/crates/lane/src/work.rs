use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs};
use machines::Machine;
use machines::task::{State, holds_a_candidate};
use store::Store;
use tracker::{Claim, Task, TaskId, Tracker, Wait};

use crate::git::Git;
use crate::lander::delete_ref;
use crate::run::{Settled, run};
use crate::session::left_work_message;
use crate::tools::SESSION_ENDED;
use crate::usage::{Pause, USAGE_RECHECK, read_usage};
use crate::workspace::{hold_trees, holders, is_work_tree_root, remove_work_tree};
use crate::{
    BASE_DIR, CANDIDATE_REFS, Cx, DEFAULT_EXPECTED, Error, LANDING_DIR, LANE_ACTOR, Outcome,
    Program, START_REFS, Setup, Stop, WORK_DIR,
};

pub const LANES_DIR: &str = "lanes";
pub const LANDERS_DIR: &str = "landers";
pub const CLAIM_NOT_LIVE: &str = "its claim is no longer live";

#[derive(Clone, Default)]
pub struct Programs {
    by_kind: BTreeMap<String, Program>,
}

impl Programs {
    pub fn new() -> Programs {
        Programs::default()
    }

    pub fn with(mut self, kind: &str, program: Program) -> Programs {
        self.by_kind.insert(kind.to_owned(), program);
        self
    }

    pub fn insert(&mut self, kind: &str, program: Program) {
        self.by_kind.insert(kind.to_owned(), program);
    }

    pub fn get(&self, kind: &str) -> Option<Program> {
        self.by_kind.get(kind).copied()
    }

    pub fn kinds(&self) -> impl Iterator<Item = &str> {
        self.by_kind.keys().map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Once,
    UntilEmpty,
    Forever { idle: SignedDuration },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tidied {
    pub stopped: Vec<JobId>,
    pub removed: Vec<PathBuf>,
    pub deleted_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StepTag {
    pub task: TaskId,
    pub attempt: u32,
    pub seq: u32,
}

impl StepTag {
    pub fn parse(tag: &str) -> Option<StepTag> {
        let rest = tag.strip_prefix('t')?;
        let (task, rest) = rest.split_once(".a")?;
        let (attempt, seq) = rest.split_once(".s")?;
        Some(StepTag {
            task: TaskId(task.parse().ok()?),
            attempt: attempt.parse().ok()?,
            seq: seq.parse().ok()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckRunTag {
    pub task: TaskId,
    pub attempt: u32,
    pub effect: i64,
    pub check: usize,
    pub run: u32,
}

impl CheckRunTag {
    pub fn parse(tag: &str) -> Option<CheckRunTag> {
        let rest = tag.strip_prefix('t')?;
        let (task, rest) = rest.split_once(".a")?;
        let (attempt, rest) = rest.split_once(".e")?;
        let (effect, rest) = rest.split_once(".c")?;
        let (check, run) = rest.split_once(".r")?;
        Some(CheckRunTag {
            task: TaskId(task.parse().ok()?),
            attempt: attempt.parse().ok()?,
            effect: effect.parse().ok()?,
            check: check.parse().ok()?,
            run: run.parse().ok()?,
        })
    }

    pub fn of_session(task: TaskId, attempt: u32, effect: i64) -> String {
        format!("t{task}.a{attempt}.e{effect}.c")
    }

    pub fn of_check(task: TaskId, attempt: u32, effect: i64, check: usize) -> String {
        format!(
            "{}{check}.r",
            CheckRunTag::of_session(task, attempt, effect)
        )
    }
}

impl std::fmt::Display for CheckRunTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}",
            CheckRunTag::of_check(self.task, self.attempt, self.effect, self.check),
            self.run
        )
    }
}

pub fn task_of_ref(name: &str) -> Option<TaskId> {
    let digits = if let Some(rest) = name.strip_prefix(CANDIDATE_REFS) {
        rest.strip_prefix('t')?.split_once(".a")?.0
    } else if let Some(rest) = name.strip_prefix(START_REFS) {
        rest.strip_prefix('t')?
    } else {
        name.strip_prefix("refs/heads/wf/task-")?
    };
    Some(TaskId(digits.parse().ok()?))
}

pub fn work_tree_of(name: &str) -> Option<(TaskId, u32)> {
    let rest = name.strip_prefix("task-")?;
    let (task, attempt) = rest.split_once("-a")?;
    Some((TaskId(task.parse().ok()?), attempt.parse().ok()?))
}

fn newer_than_known(tasks: &[Task], task: TaskId, attempt: u32) -> bool {
    tasks
        .iter()
        .find(|found| found.id == task)
        .is_none_or(|found| found.attempt < attempt)
}

fn live(tasks: &[Task], task: TaskId, attempt: u32) -> bool {
    newer_than_known(tasks, task, attempt)
        || tasks.iter().any(|found| {
            found.id == task && found.attempt == attempt && found.state == State::Claimed
        })
}

fn being_landed(tasks: &[Task], task: TaskId, attempt: u32) -> bool {
    newer_than_known(tasks, task, attempt)
        || tasks.iter().any(|found| {
            found.id == task && found.attempt == attempt && holds_a_candidate(found.state)
        })
}

pub fn tidy(setup: &mut Setup<'_>) -> Result<Tidied, Error> {
    let now = setup.clock.now();
    let tasks = Tracker::new(setup.store).list(None)?;
    let mut tidied = Tidied::default();
    let listed = Jobs::new(setup.store, setup.os).list(None)?;
    let open_sessions = open_sessions(setup.store)?;
    let mut jobs = Jobs::new(setup.store, setup.os);
    for job in listed {
        if job.state.is_final() || job.state == machines::job::State::Stopping {
            continue;
        }
        let tag = job.tag.as_deref();
        let (task, attempt, why) = if let Some(step) = tag.and_then(StepTag::parse) {
            if live(&tasks, step.task, step.attempt)
                || being_landed(&tasks, step.task, step.attempt)
            {
                continue;
            }
            (step.task, step.attempt, CLAIM_NOT_LIVE)
        } else if let Some(run) = tag.and_then(CheckRunTag::parse) {
            if !live(&tasks, run.task, run.attempt) {
                (run.task, run.attempt, CLAIM_NOT_LIVE)
            } else if !open_sessions.contains(&run.effect) {
                (run.task, run.attempt, SESSION_ENDED)
            } else {
                continue;
            }
        } else {
            continue;
        };
        jobs.stop(job.id, LANE_ACTOR, why, now)?;
        tracing::info!(
            name: "tidy.stopped",
            task = task.0,
            attempt,
            job = job.id.0,
            why,
            "tidy.stopped"
        );
        tidied.stopped.push(job.id);
    }
    jobs.observe_all(now)?;
    jobs.sweep()?;
    let unfinished: BTreeSet<(TaskId, u32)> = jobs
        .list(None)?
        .into_iter()
        .filter(|job| !job.state.is_final())
        .filter_map(|job| {
            let tag = job.tag.as_deref()?;
            StepTag::parse(tag)
                .map(|step| (step.task, step.attempt))
                .or_else(|| CheckRunTag::parse(tag).map(|run| (run.task, run.attempt)))
        })
        .collect();
    let git = Git {
        limit: setup.settings.git_limit,
    };
    let trees = hold_trees(&setup.state_dir)?;
    let mut stale = Vec::new();
    for (dir, in_work_dir) in [(WORK_DIR, true), (LANDING_DIR, false), (BASE_DIR, false)] {
        for (task, attempt, path) in trees_in(&setup.state_dir.join(dir))? {
            let alive = match dir {
                WORK_DIR => live(&tasks, task, attempt),
                BASE_DIR => live(&tasks, task, attempt) || being_landed(&tasks, task, attempt),
                _ => being_landed(&tasks, task, attempt),
            };
            if !alive {
                stale.push((task, attempt, path, in_work_dir));
            }
        }
    }
    stale.sort();
    for (task, attempt, path, in_work_dir) in stale {
        let found = tasks.iter().find(|found| found.id == task);
        let unfinished_task =
            found.is_some_and(|found| !matches!(found.state, State::Done | State::Dropped));
        if in_work_dir
            && unfinished_task
            && is_work_tree_root(&git, &path)
            && !git.is_clean(&path)?
        {
            if unfinished.contains(&(task, attempt)) {
                tracing::info!(
                    name: "tidy.left_for_later",
                    task = task.0,
                    attempt,
                    path = %path.display(),
                    "tidy.left_for_later"
                );
                continue;
            }
            let title = found.map_or("", |found| found.title.as_str());
            let message = left_work_message(task, title, attempt, "whose claim ended");
            git.commit_all(&path, &message)?;
            tracing::info!(
                name: "tidy.kept_left_work",
                task = task.0,
                attempt,
                commit = git.head(&path)?,
                "tidy.kept_left_work"
            );
        }
        remove_work_tree(&trees, &git, &setup.repo.root, &path)?;
        tracing::info!(
            name: "tidy.removed",
            task = task.0,
            attempt,
            path = %path.display(),
            "tidy.removed"
        );
        tidied.removed.push(path);
    }
    if !tidied.removed.is_empty() {
        git.run(&setup.repo.root, &["worktree", "prune"])?;
    }
    drop(trees);
    let root = &setup.repo.root;
    let listed = git.run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            CANDIDATE_REFS,
            START_REFS,
            "refs/heads/wf/",
        ],
    )?;
    let porcelain = git.run(root, &["worktree", "list", "--porcelain"])?;
    for name in listed.lines() {
        let Some(task) = task_of_ref(name) else {
            continue;
        };
        let finished = tasks
            .iter()
            .any(|found| found.id == task && matches!(found.state, State::Done | State::Dropped));
        if !finished || !holders(&porcelain, name).is_empty() {
            continue;
        }
        if keeps_finished_work(setup, &git, &tasks, task, name)? {
            continue;
        }
        delete_ref(&git, root, name)?;
        tracing::info!(name: "tidy.deleted_ref", task = task.0, git_ref = name, "tidy.deleted_ref");
        tidied.deleted_refs.push(name.to_owned());
    }
    Ok(tidied)
}

fn keeps_finished_work(
    setup: &Setup<'_>,
    git: &Git,
    tasks: &[Task],
    task: TaskId,
    name: &str,
) -> Result<bool, Error> {
    let done = tasks
        .iter()
        .any(|found| found.id == task && found.state == State::Done);
    if !done || !name.starts_with("refs/heads/") || landed(setup.store, task)? {
        return Ok(false);
    }
    let tracking = format!("refs/remotes/{}/{}", setup.repo.remote, setup.repo.branch);
    let on_the_remote = git
        .ran(
            &setup.repo.root,
            &["merge-base", "--is-ancestor", name, &tracking],
        )?
        .code
        == Some(0);
    if !on_the_remote {
        tracing::debug!(
            name: "tidy.kept_finished_branch",
            task = task.0,
            git_ref = name,
            "tidy.kept_finished_branch"
        );
    }
    Ok(!on_the_remote)
}

fn landed(store: &Store, task: TaskId) -> Result<bool, Error> {
    Ok(store.sql().query_row(
        "SELECT EXISTS (SELECT 1 FROM effect WHERE task = ?1 AND kind = 'push'
           AND json_extract(result, '$.push') = 'landed')",
        [task.0],
        |row| row.get(0),
    )?)
}

fn open_sessions(store: &Store) -> Result<BTreeSet<i64>, Error> {
    Ok(store
        .sql()
        .prepare("SELECT id FROM effect WHERE kind IN ('session', 'review') AND result IS NULL")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn trees_in(dir: &Path) -> Result<Vec<(TaskId, u32, PathBuf)>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                what: "read",
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::Io {
            what: "read",
            path: dir.to_path_buf(),
            source,
        })?;
        if let Some((task, attempt)) = entry.file_name().to_str().and_then(work_tree_of) {
            found.push((task, attempt, entry.path()));
        }
    }
    Ok(found)
}

fn no_program(_cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    Err(Stop::NoProgram {
        kind: task.kind.clone(),
    })
}

fn work_one(setup: &mut Setup<'_>, programs: &Programs, claim: &Claim) -> Settled {
    let program = programs.get(&claim.task.kind).unwrap_or(no_program);
    run(setup, program, claim)
}

pub fn work(setup: &mut Setup<'_>, programs: &Programs, mode: Mode) -> Result<Vec<Settled>, Error> {
    let span = tracing::info_span!("lane", holder = setup.settings.holder);
    let _entered = span.enter();
    let mut settled = Vec::new();
    loop {
        expire_lapsed(setup)?;
        hand_back_held_outside_labels(setup)?;
        tidy(setup)?;
        let held = Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .held_by(&setup.settings.holder)?;
        for claim in held {
            settled.push(work_one(setup, programs, &claim));
            if mode == Mode::Once {
                return Ok(settled);
            }
        }
        let now = setup.clock.now();
        let run = match setup.settings.run {
            Some(id) => Some(tracker::Runs::new(setup.store).get(id)?),
            None => None,
        };
        if let Some(run) = &run
            && let Some(why) = stops_claiming(&setup.settings.holder, run, now)
        {
            tracing::info!(
                name: "lane.stops_claiming",
                holder = setup.settings.holder,
                run = run.id.0,
                why = %why,
                "lane.stops_claiming"
            );
            return Ok(settled);
        }
        if let Some(pause) = usage_pause(setup, now) {
            log_paused(setup, Some(&pause));
            let wake = pause
                .until
                .duration_since(now)
                .min(USAGE_RECHECK)
                .max(SignedDuration::from_secs(1));
            setup.clock.sleep(wake);
            match mode {
                Mode::Forever { .. } => continue,
                Mode::Once | Mode::UntilEmpty => return Ok(settled),
            }
        }
        log_paused(setup, None);
        let too_long = match &run {
            Some(run) => too_long_kinds(setup, run, now)?,
            None => Vec::new(),
        };
        let claimed = Tracker::new(setup.store)
            .with_max_attempts(setup.settings.max_attempts)
            .with_queue_cap(setup.settings.queue_cap)
            .with_labels(setup.settings.labels.clone())
            .with_too_long(too_long)
            .claim(&setup.settings.holder, setup.settings.lease_ttl, now)?;
        match (claimed, mode) {
            (Ok(claim), Mode::Once) => {
                settled.push(work_one(setup, programs, &claim));
                return Ok(settled);
            }
            (Ok(claim), _) => settled.push(work_one(setup, programs, &claim)),
            (Err(Wait::Empty), Mode::Once | Mode::UntilEmpty) => return Ok(settled),
            (Err(Wait::Empty), Mode::Forever { idle }) => setup.clock.sleep(idle),
            (Err(Wait::QueueFull), Mode::Forever { idle }) => {
                tracing::info!(name: "lane.queue_full", holder = setup.settings.holder, "lane.queue_full");
                setup.clock.sleep(idle);
            }
            (Err(Wait::QueueFull), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(name: "lane.queue_full", holder = setup.settings.holder, "lane.queue_full");
                setup.clock.sleep(setup.settings.poll);
            }
            (Err(wait @ Wait::Blocked { .. }), Mode::Forever { idle }) => {
                tracing::info!(name: "lane.blocked", holder = setup.settings.holder, waits = %wait, "lane.blocked");
                setup.clock.sleep(idle);
            }
            (Err(wait @ Wait::Blocked { in_flight: 0, .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(
                    name: "lane.blocked_on_owner",
                    holder = setup.settings.holder,
                    waits = %wait,
                    "lane.blocked_on_owner"
                );
                return Ok(settled);
            }
            (Err(Wait::Blocked { in_flight, .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(name: "lane.blocked", holder = setup.settings.holder, in_flight, "lane.blocked");
                setup.clock.sleep(setup.settings.poll);
            }
            (Err(Wait::OnlyOtherLabels { queued }), Mode::Forever { idle }) => {
                tracing::info!(
                    name: "lane.only_other_labels",
                    holder = setup.settings.holder,
                    labels = %setup.settings.labels,
                    queued,
                    "lane.only_other_labels"
                );
                setup.clock.sleep(idle);
            }
            (Err(wait @ Wait::NothingFits { .. }), Mode::Forever { idle }) => {
                tracing::info!(name: "lane.nothing_fits", holder = setup.settings.holder, waits = %wait, "lane.nothing_fits");
                setup.clock.sleep(idle);
            }
            (Err(wait @ Wait::NothingFits { .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(name: "lane.nothing_fits", holder = setup.settings.holder, waits = %wait, "lane.nothing_fits");
                return Ok(settled);
            }
            (Err(Wait::OnlyOtherLabels { queued }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(
                    name: "lane.only_other_labels",
                    holder = setup.settings.holder,
                    labels = %setup.settings.labels,
                    queued,
                    "lane.only_other_labels"
                );
                return Ok(settled);
            }
        }
    }
}

static PAUSES_LOGGED: Mutex<BTreeMap<String, Timestamp>> = Mutex::new(BTreeMap::new());

fn log_paused(setup: &Setup<'_>, pause: Option<&Pause>) {
    let key = format!("{}\n{}", setup.state_dir.display(), setup.settings.holder);
    let mut logged = PAUSES_LOGGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match pause {
        Some(pause) if logged.get(&key) != Some(&pause.until) => {
            tracing::info!(
                name: "lane.paused_for_usage",
                holder = setup.settings.holder,
                until = %pause.until,
                why = pause.why,
                "lane.paused_for_usage"
            );
            logged.insert(key, pause.until);
        }
        Some(_) => {}
        None => {
            if logged.remove(&key).is_some() {
                tracing::info!(name: "lane.resumed_after_usage", holder = setup.settings.holder, "lane.resumed_after_usage");
            }
        }
    }
}

pub fn usage_pause(setup: &Setup<'_>, now: Timestamp) -> Option<Pause> {
    let path = setup.settings.usage_file.as_ref()?;
    read_usage(path).pause(now, setup.settings.pause_below)
}

pub fn stops_claiming(
    holder: &str,
    run: &tracker::Run,
    now: Timestamp,
) -> Option<tracker::StopsClaiming> {
    let lane = tracker::lane_of_holder(holder).unwrap_or(u32::MAX);
    run.stops_claiming(lane, now)
}

pub fn expected_length(setup: &Setup<'_>, kind: &str) -> Result<SignedDuration, Error> {
    if let Some(expected) = setup.settings.expects.get(kind) {
        return Ok(*expected);
    }
    Ok(tracker::median_finished_attempt(setup.store.sql(), kind)?.unwrap_or(DEFAULT_EXPECTED))
}

fn too_long_kinds(
    setup: &Setup<'_>,
    run: &tracker::Run,
    now: Timestamp,
) -> Result<Vec<String>, Error> {
    let mut too_long = Vec::new();
    for kind in tracker::queued_kinds(setup.store.sql())? {
        let expected = expected_length(setup, &kind)?;
        if !run.fits(expected, now) {
            tracing::debug!(
                name: "lane.kind_wont_fit",
                kind,
                expected_ms = expected.as_millis(),
                "lane.kind_wont_fit"
            );
            too_long.push(kind);
        }
    }
    Ok(too_long)
}

fn hand_back_held_outside_labels(setup: &mut Setup<'_>) -> Result<(), Error> {
    if setup.settings.labels.is_everything() {
        return Ok(());
    }
    let taken = Tracker::new(setup.store)
        .with_labels(setup.settings.labels.clone())
        .held_by(&setup.settings.holder)?;
    let reason = format!(
        "lane {} now runs with labels {}, which do not take this task: handed back for a lane that does, without counting as a failed attempt",
        setup.settings.holder, setup.settings.labels
    );
    for claim in Tracker::new(setup.store).held_by(&setup.settings.holder)? {
        if taken.iter().any(|taken| taken.task.id == claim.task.id) {
            continue;
        }
        let now = setup.clock.now();
        let task = Tracker::new(setup.store).let_go(claim.task.id, claim.attempt, &reason, now)?;
        tracing::info!(
            name: "lane.handed_back_outside_labels",
            holder = setup.settings.holder,
            task = claim.task.id.0,
            attempt = claim.attempt,
            labels = %setup.settings.labels,
            state = %task.state,
            "lane.handed_back_outside_labels"
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct NameGuard {
    _file: File,
    path: PathBuf,
}

impl NameGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn expire_lapsed(setup: &mut Setup<'_>) -> Result<Vec<Task>, Error> {
    let now = setup.clock.now();
    expire_claims_of_gone_holders(
        setup.store,
        &setup.state_dir,
        setup.settings.max_attempts,
        now,
    )
}

pub fn expire_claims_of_gone_holders(
    store: &mut Store,
    state_dir: &Path,
    max_attempts: u32,
    now: Timestamp,
) -> Result<Vec<Task>, Error> {
    let gone = |holder: &str| match holder_gone(state_dir, holder) {
        Ok(gone) => gone,
        Err(error) => {
            tracing::warn!(name: "lane.probe_failed", holder, why = %error, "lane.probe_failed");
            false
        }
    };
    Ok(Tracker::new(store)
        .with_max_attempts(max_attempts)
        .expire(now, &gone)?)
}

pub fn holder_gone(state_dir: &Path, holder: &str) -> Result<bool, Error> {
    let path = name_lock(state_dir, LANES_DIR, holder);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(source) => {
            return Err(Error::Io {
                what: "open",
                path,
                source,
            });
        }
    };
    match file.try_lock_shared() {
        Ok(()) => {
            drop(file);
            Ok(true)
        }
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(source)) => Err(Error::Io {
            what: "probe the lock on",
            path,
            source,
        }),
    }
}

fn name_lock(state_dir: &Path, under: &str, holder: &str) -> PathBuf {
    state_dir.join(under).join(format!("{holder}.lock"))
}

pub const HOLD_TRIES: u32 = 10;
pub const HOLD_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(20);

pub fn hold_name(state_dir: &Path, holder: &str) -> Result<NameGuard, Error> {
    hold(state_dir, LANES_DIR, holder)
}

pub const KEEPERS_DIR: &str = "keepers";

pub fn hold_keeper(state_dir: &Path) -> Result<NameGuard, Error> {
    hold(state_dir, KEEPERS_DIR, "keeper")
}

pub fn hold_lander(state_dir: &Path, branch: &str) -> Result<NameGuard, Error> {
    hold(state_dir, LANDERS_DIR, &branch.replace('/', "%2F")).map_err(|error| match error {
        Error::NameTaken { .. } => Error::LanderTaken {
            branch: branch.to_owned(),
        },
        other => other,
    })
}

fn hold(state_dir: &Path, under: &str, holder: &str) -> Result<NameGuard, Error> {
    let dir = state_dir.join(under);
    std::fs::create_dir_all(&dir).map_err(|source| Error::Io {
        what: "create",
        path: dir.clone(),
        source,
    })?;
    let path = name_lock(state_dir, under, holder);
    let io = |source| Error::Io {
        what: "open",
        path: path.clone(),
        source,
    };
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(io)?;
    let mut tries = 1;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(NameGuard { _file: file, path }),
            Err(TryLockError::WouldBlock) if tries < HOLD_TRIES => {
                tries += 1;
                std::thread::sleep(HOLD_RETRY_AFTER);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Error::NameTaken {
                    holder: holder.to_owned(),
                });
            }
            Err(TryLockError::Error(source)) => {
                return Err(Error::Io {
                    what: "lock",
                    path,
                    source,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use machines::task::State;
    use tracker::{Task, TaskId};

    use super::{CheckRunTag, StepTag, being_landed, live, work_tree_of};

    fn known(state: State, attempt: u32) -> Vec<Task> {
        vec![Task {
            id: TaskId(5),
            title: String::from("t"),
            body: String::new(),
            kind: String::from("task"),
            state,
            attempt,
            holder: None,
            lease_until: None,
            created_at: Timestamp::UNIX_EPOCH,
            refusals: 0,
            candidate: None,
            starts_from: None,
            payload: serde_json::Value::Null,
            key: None,
            labels: Vec::new(),
            priority: 0,
        }]
    }

    #[test]
    fn what_another_lane_made_after_tidy_read_the_tasks_is_kept() {
        assert!(live(&known(State::Queued, 0), TaskId(5), 1));
        assert!(live(&[], TaskId(5), 1));
        assert!(!live(&known(State::Queued, 1), TaskId(5), 1));
        assert!(!live(&known(State::Claimed, 2), TaskId(5), 1));
        assert!(being_landed(&known(State::ReadyToLand, 1), TaskId(5), 1));
        assert!(being_landed(&known(State::Claimed, 0), TaskId(5), 1));
        assert!(!being_landed(&known(State::Done, 1), TaskId(5), 1));
    }

    #[test]
    fn a_check_run_tag_reads_back_and_is_never_taken_for_a_step() {
        let tag = CheckRunTag {
            task: TaskId(12),
            attempt: 3,
            effect: 40,
            check: 1,
            run: 2,
        };
        assert_eq!(tag.to_string(), "t12.a3.e40.c1.r2");
        assert_eq!(CheckRunTag::parse("t12.a3.e40.c1.r2"), Some(tag));
        assert_eq!(StepTag::parse(&tag.to_string()), None);
        assert!(
            tag.to_string()
                .starts_with(&CheckRunTag::of_check(TaskId(12), 3, 40, 1))
        );
        assert!(
            !tag.to_string()
                .starts_with(&CheckRunTag::of_check(TaskId(12), 3, 4, 1))
        );
        for bad in [
            "",
            "t12.a3.s7",
            "t12.a3.e40.c1",
            "t12.a3.e40.c1.r",
            "t12.a3.ex.c1.r2",
        ] {
            assert_eq!(CheckRunTag::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_step_tag_and_a_work_tree_name_read_back_as_task_and_attempt() {
        assert_eq!(
            StepTag::parse("t12.a3.s7"),
            Some(StepTag {
                task: TaskId(12),
                attempt: 3,
                seq: 7
            })
        );
        for bad in ["", "t1.a2", "x1.a2.s3", "t1.a2.s"] {
            assert_eq!(StepTag::parse(bad), None, "{bad}");
        }
        assert_eq!(StepTag::parse("t12.a3.e40.c1.r2"), None);
        assert_eq!(work_tree_of("task-4-a2"), Some((TaskId(4), 2)));
        assert_eq!(work_tree_of("task-4"), None);
        assert_eq!(work_tree_of("notes"), None);
        assert_eq!(
            super::task_of_ref("refs/wf/candidate/t12.a3"),
            Some(TaskId(12))
        );
        assert_eq!(super::task_of_ref("refs/heads/wf/task-7"), Some(TaskId(7)));
        assert_eq!(super::task_of_ref("refs/wf/start/t9"), Some(TaskId(9)));
        assert_eq!(super::task_of_ref("refs/wf/start/9"), None);
        assert_eq!(super::task_of_ref("refs/heads/wf/task-7x"), None);
        assert_eq!(super::task_of_ref("refs/heads/main"), None);
    }
}
