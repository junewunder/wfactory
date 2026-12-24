use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use machines::unit::{State, holds_a_candidate, is_held};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{Claim, LaneWaits, Resume, Tracker, Unit, UnitId, Wait, WaitsOn};

use crate::claim_hold::{ClaimsHeld, HELD_RELOOK, claims_held};
use crate::files_copy::FilesCopy;
use crate::git::Git;
use crate::issues::{Listed, PassedOver};
use crate::keyed::KEYED_DIR;
use crate::missing_program::{NamedWorker, pause_of_worker};
use crate::plan_try::{give_back, longest, pause_unless_it_tries, tries_as};
use crate::review::REVIEW_STEP;
use crate::run::{Settled, run};
use crate::session::{SESSION_STEP, left_work_message};
use crate::session_build::{SessionBuildTag, session_build_place_of};
use crate::session_jobs::kept_by_waits_anywhere;
use crate::start::stop_started_jobs_past_their_limit;
use crate::take::{LaneKind, PassedOnGithub, Take, TakeFailed, Took, queued_units};
use crate::tools::{SESSION_ENDED, session_place_of};
use crate::usage::{Pause, USAGE_RECHECK};
use crate::workspace::{TreesHeld, hold_trees, is_work_tree_root, remove_work_tree};
use crate::{
    BASE_DIR, Cx, DEFAULT_EXPECTED, Error, LANDING_DIR, LANE_ACTOR, Outcome, Program, Setup, Stop,
    WORK_DIR,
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
    pub builds: crate::entries::Pruned,
    pub gave_back: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StepTag {
    pub unit: UnitId,
    pub attempt: u32,
    pub seq: u32,
}

impl StepTag {
    pub fn parse(tag: &str) -> Option<StepTag> {
        let rest = tag.strip_prefix('t')?;
        let (unit, rest) = rest.split_once(".a")?;
        let (attempt, seq) = rest.split_once(".s")?;
        Some(StepTag {
            unit: UnitId(unit.parse().ok()?),
            attempt: attempt.parse().ok()?,
            seq: seq.parse().ok()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckRunTag {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub check: usize,
    pub run: u32,
}

impl CheckRunTag {
    pub fn parse(tag: &str) -> Option<CheckRunTag> {
        let rest = tag.strip_prefix('t')?;
        let (unit, rest) = rest.split_once(".a")?;
        let (attempt, rest) = rest.split_once(".e")?;
        let (effect, rest) = rest.split_once(".c")?;
        let (check, run) = rest.split_once(".r")?;
        Some(CheckRunTag {
            unit: UnitId(unit.parse().ok()?),
            attempt: attempt.parse().ok()?,
            effect: effect.parse().ok()?,
            check: check.parse().ok()?,
            run: run.parse().ok()?,
        })
    }

    pub fn of_session(unit: UnitId, attempt: u32, effect: i64) -> String {
        format!("t{unit}.a{attempt}.e{effect}.c")
    }

    pub fn of_check(unit: UnitId, attempt: u32, effect: i64, check: usize) -> String {
        format!(
            "{}{check}.r",
            CheckRunTag::of_session(unit, attempt, effect)
        )
    }
}

impl std::fmt::Display for CheckRunTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}",
            CheckRunTag::of_check(self.unit, self.attempt, self.effect, self.check),
            self.run
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionJobTag {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub offered: usize,
    pub run: u32,
}

impl SessionJobTag {
    pub fn parse(tag: &str) -> Option<SessionJobTag> {
        let rest = tag.strip_prefix('t')?;
        let (unit, rest) = rest.split_once(".a")?;
        let (attempt, rest) = rest.split_once(".e")?;
        let (effect, rest) = rest.split_once(".j")?;
        let (offered, run) = rest.split_once(".r")?;
        Some(SessionJobTag {
            unit: UnitId(unit.parse().ok()?),
            attempt: attempt.parse().ok()?,
            effect: effect.parse().ok()?,
            offered: offered.parse().ok()?,
            run: run.parse().ok()?,
        })
    }

    pub fn of_attempt(unit: UnitId, attempt: u32) -> String {
        format!("t{unit}.a{attempt}.e")
    }

    pub fn of_session(unit: UnitId, attempt: u32, effect: i64) -> String {
        format!("{}{effect}.j", SessionJobTag::of_attempt(unit, attempt))
    }

    pub fn of_offered(unit: UnitId, attempt: u32, effect: i64, offered: usize) -> String {
        format!(
            "{}{offered}.r",
            SessionJobTag::of_session(unit, attempt, effect)
        )
    }
}

impl std::fmt::Display for SessionJobTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}",
            SessionJobTag::of_offered(self.unit, self.attempt, self.effect, self.offered),
            self.run
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCopyTag {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub run: u32,
}

impl SessionCopyTag {
    pub fn parse(tag: &str) -> Option<SessionCopyTag> {
        let (unit, attempt, effect) = SessionCopyTag::session_named_in(tag)?;
        let run = tag.strip_prefix(&SessionCopyTag::of_session((unit, attempt, effect)))?;
        Some(SessionCopyTag {
            unit,
            attempt,
            effect,
            run: run.parse().ok()?,
        })
    }

    pub(crate) fn session_named_in(name: &str) -> Option<(UnitId, u32, i64)> {
        let (unit, rest) = name.strip_prefix('t')?.split_once(".a")?;
        let (attempt, rest) = rest.split_once(".e")?;
        let (effect, _) = rest.split_once(".n")?;
        Some((
            UnitId(unit.parse().ok()?),
            attempt.parse().ok()?,
            effect.parse().ok()?,
        ))
    }

    pub fn of_session((unit, attempt, effect): (UnitId, u32, i64)) -> String {
        format!("t{unit}.a{attempt}.e{effect}.n")
    }
}

impl std::fmt::Display for SessionCopyTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}",
            SessionCopyTag::of_session((self.unit, self.attempt, self.effect)),
            self.run
        )
    }
}

pub fn attempt_of_job(tag: &str) -> Option<(UnitId, u32)> {
    StepTag::parse(tag)
        .map(|step| (step.unit, step.attempt))
        .or_else(|| CheckRunTag::parse(tag).map(|run| (run.unit, run.attempt)))
        .or_else(|| SessionJobTag::parse(tag).map(|job| (job.unit, job.attempt)))
        .or_else(|| SessionBuildTag::parse(tag).map(|built| (built.unit, built.attempt)))
        .or_else(|| SessionCopyTag::parse(tag).map(|copy| (copy.unit, copy.attempt)))
}

pub fn ended_by_its_silence_limit(store: &Store, tag: &str) -> Result<bool, Error> {
    let Some(step) = StepTag::parse(tag) else {
        return Ok(false);
    };
    let kind: Option<String> = store
        .sql()?
        .query_row(
            "SELECT kind FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3",
            params![step.unit.0, step.attempt, step.seq],
            |row| row.get(0),
        )
        .optional()?;
    Ok(kind.is_some_and(|kind| matches!(kind.as_str(), SESSION_STEP | REVIEW_STEP)))
}

pub fn unit_of_ref(name: &str) -> Option<UnitId> {
    let digits = if let Some(rest) = name.strip_prefix(crate::CANDIDATE_REFS) {
        rest.strip_prefix('t')?.split_once(".a")?.0
    } else if let Some(rest) = name.strip_prefix(crate::START_REFS) {
        rest.strip_prefix('t')?
    } else {
        name.strip_prefix(crate::PR_REFS)?.strip_prefix('t')?
    };
    Some(UnitId(digits.parse().ok()?))
}

pub fn work_tree_of(name: &str) -> Option<(UnitId, u32)> {
    let rest = name.strip_prefix("unit-")?;
    let (unit, attempt) = rest.split_once("-a")?;
    Some((UnitId(unit.parse().ok()?), attempt.parse().ok()?))
}

fn newer_than_known(units: &[Unit], unit: UnitId, attempt: u32) -> bool {
    units
        .iter()
        .find(|found| found.id == unit)
        .is_none_or(|found| found.attempt < attempt)
}

pub(crate) fn live(units: &[Unit], unit: UnitId, attempt: u32) -> bool {
    newer_than_known(units, unit, attempt)
        || units.iter().any(|found| {
            found.id == unit
                && found.attempt == attempt
                && (is_held(found.state) || found.state == State::Waiting)
        })
}

pub(crate) fn step_may_come_back(units: &[Unit], unit: UnitId, attempt: u32) -> bool {
    live(units, unit, attempt) || being_landed(units, unit, attempt)
}

fn being_landed(units: &[Unit], unit: UnitId, attempt: u32) -> bool {
    newer_than_known(units, unit, attempt)
        || units.iter().any(|found| {
            found.id == unit && found.attempt == attempt && holds_a_candidate(found.state)
        })
}

pub fn tidy(setup: &mut Setup<'_>) -> Result<Tidied, Error> {
    let now = setup.clock.now();
    crate::draft_close::tidy(setup, now)?;
    let units = Tracker::new(setup.store).list(None)?;
    let mut tidied = Tidied::default();
    let listed = Jobs::new(setup.store, setup.os).list(None)?;
    let open_sessions = open_sessions(setup.store)?;
    let kept = kept_by_waits_anywhere(setup.store.sql()?)?;
    let mut jobs = Jobs::new(setup.store, setup.os);
    for job in listed {
        if job.state.is_final() || job.state == machines::job::State::Stopping {
            continue;
        }
        let tag = job.tag.as_deref();
        let (unit, attempt, why) = if let Some(step) = tag.and_then(StepTag::parse) {
            if live(&units, step.unit, step.attempt)
                || being_landed(&units, step.unit, step.attempt)
            {
                continue;
            }
            (step.unit, step.attempt, CLAIM_NOT_LIVE)
        } else if let Some(run) = tag.and_then(CheckRunTag::parse) {
            if !live(&units, run.unit, run.attempt) {
                (run.unit, run.attempt, CLAIM_NOT_LIVE)
            } else if !open_sessions.contains(&run.effect) {
                (run.unit, run.attempt, SESSION_ENDED)
            } else {
                continue;
            }
        } else if let Some(built) = tag.and_then(SessionBuildTag::parse) {
            if !live(&units, built.unit, built.attempt) {
                (built.unit, built.attempt, CLAIM_NOT_LIVE)
            } else if !open_sessions.contains(&built.effect) {
                (built.unit, built.attempt, SESSION_ENDED)
            } else {
                continue;
            }
        } else if let Some(copy) = tag.and_then(SessionCopyTag::parse) {
            if !live(&units, copy.unit, copy.attempt) {
                (copy.unit, copy.attempt, CLAIM_NOT_LIVE)
            } else if !open_sessions.contains(&copy.effect) {
                (copy.unit, copy.attempt, SESSION_ENDED)
            } else {
                continue;
            }
        } else if let Some(started) = tag.and_then(SessionJobTag::parse) {
            if !live(&units, started.unit, started.attempt) {
                (started.unit, started.attempt, CLAIM_NOT_LIVE)
            } else if !open_sessions.contains(&started.effect) && !kept.contains(&job.id) {
                (started.unit, started.attempt, SESSION_ENDED)
            } else {
                continue;
            }
        } else {
            continue;
        };
        if !jobs.stop(job.id, LANE_ACTOR, why, now)?.asked {
            continue;
        }
        tracing::info!(
            name: "tidy.stopped",
            unit = unit.0,
            attempt,
            job = job.id.0,
            why,
            "tidy.stopped"
        );
        tidied.stopped.push(job.id);
    }
    drop(jobs);
    tidied.stopped.extend(stop_started_jobs_past_their_limit(
        setup.store,
        setup.os,
        setup.clock,
        &mut setup.watched,
        &setup.settings.build,
        now,
    )?);
    let mut jobs = Jobs::new(setup.store, setup.os);
    jobs.observe_all(now)?;
    jobs.sweep()?;
    drop(jobs);
    let mut copies = copies_of_sessions(&setup.state_dir)?;
    copies.retain(|(session, _)| !is_open(*session, &units, &open_sessions));
    let mut places = session_places(&setup.state_dir)?;
    places.retain(|(place, _)| !is_open(place.session(), &units, &open_sessions));
    if !copies.is_empty() || !places.is_empty() {
        let look = Look::now(setup)?;
        copies.retain(|(session, copy)| !look.is_copy_used(*session, copy));
        places.retain(|(place, _)| !look.is_place_used(place));
    }
    for ((unit, attempt, effect), copy) in copies {
        copy.remove(&setup.repo.root)?;
        tracing::info!(
            name: "tidy.removed",
            unit = unit.0,
            attempt,
            effect,
            path = %copy.dir().display(),
            "tidy.removed"
        );
        tidied.removed.push(copy.dir());
    }
    for (place, path) in places {
        let (unit, attempt, effect) = place.session();
        let _alone = crate::keyed::hold_tree(
            &path.join(crate::keyed::KEYED_TREE),
            crate::keyed::TreeLock::Exclusive,
        )?;
        std::fs::remove_dir_all(&path).map_err(|source| Error::Io {
            what: "remove",
            path: path.clone(),
            source,
        })?;
        tracing::info!(
            name: "tidy.removed",
            unit = unit.0,
            attempt,
            effect,
            path = %path.display(),
            "tidy.removed"
        );
        tidied.removed.push(path);
    }
    let git = Git::limited_to(setup.settings.git_limit);
    let last_look = setup.watched.refs.take();
    let trees = hold_trees(&setup.state_dir)?;
    if !left_trees(&setup.state_dir, &units)?.is_empty() {
        tidied
            .removed
            .extend(remove_left_trees(setup, &git, &trees)?);
    }
    if !tidied.removed.is_empty() {
        git.run(&setup.repo.root, &["worktree", "prune"])?;
    }
    let last_look = last_look.filter(|_| tidied.removed.is_empty());
    tidied.deleted_refs =
        crate::unit_refs::delete_of_finished(setup, &git, trees, &units, last_look)?;
    tidied.builds = crate::entries::prune(
        setup.store,
        &setup.state_dir,
        setup.settings.builds_kept_unused,
        now,
    )?;
    crate::pictures::remove_unneeded(setup.store, &setup.state_dir, now)?;
    tidied.gave_back = crate::give_back::give_back_builds(
        &Jobs::new(setup.store, setup.os),
        setup.settings.git_limit,
    )?;
    Ok(tidied)
}

struct Look {
    units: Vec<Unit>,
    open_sessions: BTreeSet<i64>,
    running: Vec<Job>,
    unfinished: BTreeSet<(UnitId, u32)>,
    running_in_places: BTreeSet<String>,
}

impl Look {
    fn now(setup: &mut Setup<'_>) -> Result<Look, Error> {
        let units = Tracker::new(setup.store).list(None)?;
        let open_sessions = open_sessions(setup.store)?;
        let running: Vec<Job> = Jobs::new(setup.store, setup.os)
            .list(None)?
            .into_iter()
            .filter(|job| !job.state.is_final())
            .collect();
        let tags = || running.iter().filter_map(|job| job.tag.as_deref());
        Ok(Look {
            units,
            open_sessions,
            unfinished: tags().filter_map(attempt_of_job).collect(),
            running_in_places: tags().filter_map(place_of_job).collect(),
            running,
        })
    }

    fn is_place_used(&self, place: &Place) -> bool {
        is_open(place.session(), &self.units, &self.open_sessions)
            || self.running_in_places.contains(&place.prefix())
    }

    fn is_copy_used(&self, session: (UnitId, u32, i64), copy: &FilesCopy) -> bool {
        is_open(session, &self.units, &self.open_sessions)
            || self.running.iter().any(|job| copy.is_worked_by(job))
    }
}

fn is_open(
    (unit, attempt, effect): (UnitId, u32, i64),
    units: &[Unit],
    open_sessions: &BTreeSet<i64>,
) -> bool {
    live(units, unit, attempt) && open_sessions.contains(&effect)
}

fn place_of_job(tag: &str) -> Option<String> {
    let place = CheckRunTag::parse(tag).map(Place::Check).or_else(|| {
        SessionBuildTag::parse(tag)
            .map(|built| Place::Builds(built.unit, built.attempt, built.effect))
    })?;
    Some(place.prefix())
}

fn left_trees(
    state_dir: &Path,
    units: &[Unit],
) -> Result<Vec<(UnitId, u32, PathBuf, bool)>, Error> {
    let mut left = Vec::new();
    for (dir, in_work_dir) in [(WORK_DIR, true), (LANDING_DIR, false), (BASE_DIR, false)] {
        for (unit, attempt, path) in trees_in(&state_dir.join(dir))? {
            let alive = match dir {
                WORK_DIR => live(units, unit, attempt),
                BASE_DIR => step_may_come_back(units, unit, attempt),
                _ => being_landed(units, unit, attempt),
            };
            if !alive {
                left.push((unit, attempt, path, in_work_dir));
            }
        }
    }
    left.sort();
    Ok(left)
}

fn remove_left_trees(
    setup: &mut Setup<'_>,
    git: &Git<'_>,
    trees: &TreesHeld,
) -> Result<Vec<PathBuf>, Error> {
    let look = Look::now(setup)?;
    let mut removed = Vec::new();
    for (unit, attempt, path, in_work_dir) in left_trees(&setup.state_dir, &look.units)? {
        if look.unfinished.contains(&(unit, attempt)) {
            tracing::info!(
                name: "tidy.left_for_later",
                unit = unit.0,
                attempt,
                path = %path.display(),
                "tidy.left_for_later"
            );
            continue;
        }
        let git = git.in_trees_of(setup.store, unit, attempt);
        let found = look.units.iter().find(|found| found.id == unit);
        let unfinished_unit =
            found.is_some_and(|found| !matches!(found.state, State::Done | State::Dropped));
        if in_work_dir
            && unfinished_unit
            && is_work_tree_root(&git, &path)
            && !git.is_clean(&path)?
        {
            let title = found.map_or("", |found| found.title.as_str());
            let message = left_work_message(unit, title, attempt, "whose claim ended");
            match git.commit_all(&path, &message) {
                Err(error) if error.is_a_lock_another_git_holds() => {
                    tracing::warn!(
                        name: "tidy.left_for_later",
                        unit = unit.0,
                        attempt,
                        path = %path.display(),
                        why = %error,
                        "tidy.left_for_later"
                    );
                    continue;
                }
                committed => committed?,
            };
            tracing::info!(
                name: "tidy.kept_left_work",
                unit = unit.0,
                attempt,
                commit = git.head(&path)?,
                "tidy.kept_left_work"
            );
        }
        remove_work_tree(trees, &git, &setup.repo.root, &path)?;
        tracing::info!(
            name: "tidy.removed",
            unit = unit.0,
            attempt,
            path = %path.display(),
            "tidy.removed"
        );
        removed.push(path);
    }
    Ok(removed)
}

fn open_sessions(store: &Store) -> Result<BTreeSet<i64>, Error> {
    Ok(store
        .sql()?
        .prepare("SELECT id FROM effect WHERE kind IN ('session', 'review') AND result IS NULL")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

enum Place {
    Check(CheckRunTag),
    Builds(UnitId, u32, i64),
}

impl Place {
    fn session(&self) -> (UnitId, u32, i64) {
        match self {
            Place::Check(run) => (run.unit, run.attempt, run.effect),
            Place::Builds(unit, attempt, effect) => (*unit, *attempt, *effect),
        }
    }

    fn prefix(&self) -> String {
        match self {
            Place::Check(run) => {
                CheckRunTag::of_check(run.unit, run.attempt, run.effect, run.check)
            }
            Place::Builds(unit, attempt, effect) => {
                SessionBuildTag::of_session(*unit, *attempt, *effect)
            }
        }
    }
}

type SessionCopy = ((UnitId, u32, i64), FilesCopy);

fn copies_of_sessions(state_dir: &Path) -> Result<Vec<SessionCopy>, Error> {
    Ok(FilesCopy::of_units(state_dir)?
        .into_iter()
        .filter_map(|copy| Some((copy.session()?, copy)))
        .collect())
}

fn session_places(state_dir: &Path) -> Result<Vec<(Place, PathBuf)>, Error> {
    let dir = state_dir.join(KEYED_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                what: "read",
                path: dir,
                source,
            });
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::Io {
            what: "read",
            path: dir.clone(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(run) = session_place_of(name) {
            found.push((Place::Check(run), entry.path()));
        } else if let Some((unit, attempt, effect)) = session_build_place_of(name) {
            found.push((Place::Builds(unit, attempt, effect), entry.path()));
        }
    }
    found.sort_by(|left, right| left.1.cmp(&right.1));
    Ok(found)
}

fn trees_in(dir: &Path) -> Result<Vec<(UnitId, u32, PathBuf)>, Error> {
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
        if let Some((unit, attempt)) = entry.file_name().to_str().and_then(work_tree_of) {
            found.push((unit, attempt, entry.path()));
        }
    }
    Ok(found)
}

fn no_program(_cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    Err(Stop::NoProgram {
        kind: unit.kind.clone(),
    })
}

fn poll_after(setup: &mut Setup<'_>, wait: SignedDuration) {
    if let Some(between) = setup.between_polls {
        between(setup.store);
    }
    setup.clock.sleep(wait);
}

fn ask_every_due(setup: &mut Setup<'_>) {
    let Some(between) = setup.between_polls else {
        return;
    };
    let mut ran = std::collections::BTreeSet::new();
    while let crate::Between::Ran(name) = between(setup.store) {
        if !ran.insert(name) {
            return;
        }
    }
}

pub fn work_one(setup: &mut Setup<'_>, programs: &Programs, claim: &Claim) -> Settled {
    let program = programs.get(&claim.unit.kind).unwrap_or(no_program);
    let settled = run(setup, program, claim);
    setup.watched.refs = None;
    give_back(setup);
    settled
}

#[derive(Debug, Default)]
pub struct Watched {
    pub(crate) started: BTreeMap<JobId, crate::Stopwatch>,
    passed_over: PassedOver,
    pub(crate) outage: crate::GithubCalls,
    quiet: Option<Quiet>,
    grace: crate::keeper::GraceWatch,
    pub(crate) no_old_spelling_at_start: bool,
    pub(crate) refs: Option<crate::unit_refs::NothingToDelete>,
}

#[derive(Debug)]
struct Quiet {
    until: Timestamp,
    queued: Vec<(i64, i64)>,
    kind: String,
    labels: tracker::LabelFilter,
}

pub fn work(setup: &mut Setup<'_>, programs: &Programs, mode: Mode) -> Result<Vec<Settled>, Error> {
    let span = tracing::info_span!("lane", holder = setup.settings.holder);
    let _entered = span.enter();
    crate::old_spelling::refuse_work_under_the_old_spelling(setup)?;
    let mut settled = Vec::new();
    let mut asked_before_stopping = false;
    let mut worked_when_asked = 0;
    loop {
        if settled.len() != worked_when_asked {
            asked_before_stopping = false;
            worked_when_asked = settled.len();
        }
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
        let stops = run
            .as_ref()
            .and_then(|run| Some((run, stops_claiming(&setup.settings.holder, run, now)?)));
        let only_finishes_waits = match stops {
            Some((run, _)) => finishes_waits(setup, run)?,
            None => false,
        };
        if let Some((run, why)) = stops
            && !only_finishes_waits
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
        let awaited = match (only_finishes_waits, claims_held(&setup.state_dir, now)) {
            (false, Some(held)) => Some(Awaited {
                units: Tracker::new(setup.store).queued_for_work_in_flight(now)?,
                held,
            }),
            _ => None,
        };
        let pause = match usage_pause(setup, now) {
            Some(pause)
                if !only_finishes_waits
                    && Tracker::new(setup.store)
                        .held_by(&setup.settings.holder)?
                        .is_empty() =>
            {
                Some(pause)
            }
            _ => None,
        };
        record_pause(setup, pause.as_ref());
        let resumed = Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .resume(&setup.settings.holder, setup.settings.lease_ttl, now)?;
        match resumed {
            Resume::Resumed(claim) => {
                tracing::info!(
                    name: "lane.resumed",
                    holder = setup.settings.holder,
                    unit = claim.unit.id.0,
                    attempt = claim.attempt,
                    "lane.resumed"
                );
                settled.push(work_one(setup, programs, &claim));
                if mode == Mode::Once {
                    return Ok(settled);
                }
                continue;
            }
            Resume::ReadyUnderOtherLabels { ready } => tracing::info!(
                name: "lane.ready_under_other_labels",
                holder = setup.settings.holder,
                labels = %setup.settings.labels,
                ready,
                "lane.ready_under_other_labels"
            ),
            Resume::NoneReady => {}
        }
        if only_finishes_waits {
            tracing::info!(
                name: "lane.finishes_waits",
                holder = setup.settings.holder,
                "lane.finishes_waits: the stop time passed, so it claims nothing and only resumes units whose wait ends within the grace period"
            );
            match mode {
                Mode::Once => return Ok(settled),
                Mode::Forever { idle } => poll_after(setup, idle),
                Mode::UntilEmpty => poll_after(setup, setup.settings.poll),
            }
            continue;
        }
        if let Some(awaited) = awaited.as_ref().filter(|awaited| awaited.units.is_empty()) {
            if waits_out_the_hold(setup, &awaited.held, mode) {
                continue;
            }
            return Ok(settled);
        }
        let tries = pause.is_some() && tries_the_plan(setup, now);
        if let Some(pause) = pause.filter(|_| !tries) {
            let wake = pause
                .until
                .duration_since(now)
                .min(USAGE_RECHECK)
                .max(SignedDuration::from_secs(1));
            poll_after(setup, wake);
            match mode {
                Mode::Forever { .. } => continue,
                Mode::Once | Mode::UntilEmpty => return Ok(settled),
            }
        }
        if let Some(wait) = crate::outage::wait(setup, now) {
            give_back(setup);
            poll_after(setup, wait);
            continue;
        }
        let too_long = match &run {
            Some(run) => too_long_kinds(setup, programs, run, now)?,
            None => Vec::new(),
        };
        let queued = queued_units(setup.store)?;
        let kind = setup.kind.clone().unwrap_or_else(LaneKind::queue);
        let claimed = match &setup.watched.quiet {
            Some(quiet)
                if quiet.until > now
                    && awaited.is_none()
                    && quiet.queued == queued
                    && quiet.kind == kind.name()
                    && quiet.labels == setup.settings.labels =>
            {
                tracing::debug!(
                    name: "lane.every_listed_issue_held_elsewhere",
                    holder = setup.settings.holder,
                    until = %quiet.until,
                    "lane.every_listed_issue_held_elsewhere"
                );
                Err(Wait::Empty)
            }
            _ => {
                let among = awaited.as_ref().map(|awaited| awaited.units.as_slice());
                let (claimed, held_elsewhere_until) =
                    take_next(setup, &kind, (too_long, among), now)?;
                if let Some(until) = held_elsewhere_until {
                    tracing::info!(
                        name: "lane.every_listed_issue_held_elsewhere",
                        holder = setup.settings.holder,
                        until = %until,
                        "lane.every_listed_issue_held_elsewhere"
                    );
                }
                setup.watched.quiet = held_elsewhere_until.map(|until| Quiet {
                    until,
                    queued,
                    kind: kind.name().to_owned(),
                    labels: setup.settings.labels.clone(),
                });
                claimed
            }
        };
        if tries {
            match &claimed {
                Ok(_) => record_pause(setup, None),
                Err(_) => give_back(setup),
            }
        }
        if let (Err(_), Some(awaited)) = (&claimed, &awaited) {
            if waits_out_the_hold(setup, &awaited.held, mode) {
                continue;
            }
            return Ok(settled);
        }
        match (claimed, mode) {
            (Ok(claim), Mode::Once) => {
                settled.push(work_one(setup, programs, &claim));
                return Ok(settled);
            }
            (Ok(claim), _) => settled.push(work_one(setup, programs, &claim)),
            (Err(Wait::Empty), Mode::Once | Mode::UntilEmpty) => return Ok(settled),
            (Err(Wait::Empty), Mode::Forever { idle }) => setup.clock.sleep(idle),
            (
                Err(
                    Wait::QueueFullOnTheOwner { .. }
                    | Wait::Blocked { in_flight: 0, .. }
                    | Wait::Waiting { moving: 0, .. },
                ),
                Mode::Once | Mode::UntilEmpty,
            ) if !asked_before_stopping => {
                asked_before_stopping = true;
                ask_every_due(setup);
            }
            (
                Err(wait @ (Wait::QueueFull { .. } | Wait::QueueFullOnTheOwner { .. })),
                Mode::Forever { idle },
            ) => {
                tracing::info!(name: "lane.queue_full", holder = setup.settings.holder, waits = %wait, "lane.queue_full");
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::QueueFullOnTheOwner { .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(
                    name: "lane.blocked_on_owner",
                    holder = setup.settings.holder,
                    waits = %wait,
                    "lane.blocked_on_owner"
                );
                return Ok(settled);
            }
            (Err(wait @ Wait::QueueFull { .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(name: "lane.queue_full", holder = setup.settings.holder, waits = %wait, "lane.queue_full");
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::Blocked { .. }), Mode::Forever { idle }) => {
                tracing::info!(name: "lane.blocked", holder = setup.settings.holder, waits = %wait, "lane.blocked");
                poll_after(setup, idle);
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
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::LeftRunning { .. }), mode) => {
                tracing::info!(name: "lane.left_running", holder = setup.settings.holder, waits = %wait, "lane.left_running");
                let wait = match mode {
                    Mode::Forever { idle } => idle,
                    Mode::Once | Mode::UntilEmpty => setup.settings.poll,
                };
                poll_after(setup, wait);
            }
            (Err(Wait::OnlyOtherLabels { queued }), Mode::Forever { idle }) => {
                tracing::info!(
                    name: "lane.only_other_labels",
                    holder = setup.settings.holder,
                    labels = %setup.settings.labels,
                    queued,
                    "lane.only_other_labels"
                );
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::Waiting { moving: 0, .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(
                    name: "lane.blocked_on_owner",
                    holder = setup.settings.holder,
                    waits = %wait,
                    "lane.blocked_on_owner"
                );
                return Ok(settled);
            }
            (Err(wait @ Wait::Waiting { .. }), Mode::Once | Mode::UntilEmpty) => {
                tracing::info!(name: "lane.waiting", holder = setup.settings.holder, waits = %wait, "lane.waiting");
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::Waiting { .. }), Mode::Forever { idle }) => {
                tracing::info!(name: "lane.waiting", holder = setup.settings.holder, waits = %wait, "lane.waiting");
                poll_after(setup, idle);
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

struct Awaited {
    held: ClaimsHeld,
    units: Vec<UnitId>,
}

fn waits_out_the_hold(setup: &mut Setup<'_>, held: &ClaimsHeld, mode: Mode) -> bool {
    tracing::info!(
        name: "lane.claims_held",
        holder = setup.settings.holder,
        why = held.why,
        until = %held.until,
        "lane.claims_held"
    );
    let wait = match mode {
        Mode::Once => return false,
        Mode::UntilEmpty => setup.settings.poll,
        Mode::Forever { idle } => idle.min(HELD_RELOOK),
    };
    poll_after(setup, wait);
    true
}

fn take_next(
    setup: &mut Setup<'_>,
    kind: &LaneKind,
    (too_long, among): (Vec<String>, Option<&[UnitId]>),
    now: Timestamp,
) -> Result<(Result<Claim, Wait>, Option<Timestamp>), Error> {
    setup.watched.passed_over.retain(|_, until| *until > now);
    let gh = setup.settings.gh.impatient();
    let mut take = Take {
        store: setup.store,
        holder: &setup.settings.holder,
        ttl: setup.settings.lease_ttl,
        now,
        labels: &setup.settings.labels,
        max_attempts: setup.settings.max_attempts,
        queue_cap: setup.settings.queue_cap,
        too_long,
        among,
        repo: &setup.repo,
        git_limit: setup.settings.git_limit,
        gh: &gh,
        only_key: None,
        passed_over: Some((&mut setup.watched.passed_over, setup.clock)),
        listed: Listed::default(),
        passed_on_github: PassedOnGithub::default(),
    };
    let span = tracing::info_span!("take", kind = kind.name(), holder = setup.settings.holder);
    let _entered = span.enter();
    let full_before_looking_outside = if kind.takes_only_queued_units() {
        None
    } else {
        take.landing_queue_full()?
    };
    let took = match full_before_looking_outside {
        Some(full) => Ok(Took::Nothing(full)),
        None => kind.take(&mut take),
    };
    let held_elsewhere_until = match &took {
        Ok(Took::Nothing(Wait::Empty)) => take.listed().every_one_held_elsewhere_until(),
        _ => None,
    };
    let passed_on_github = std::mem::take(&mut take.passed_on_github);
    match (&took, passed_on_github) {
        (Ok(Took::Nothing(_)), PassedOnGithub::Failed { why }) => {
            crate::looks::failed(setup, kind.name(), &why);
        }
        (Ok(Took::Nothing(Wait::QueueFull { .. } | Wait::QueueFullOnTheOwner { .. })), _)
        | (Ok(_), PassedOnGithub::Unasked | PassedOnGithub::Failed { .. })
        | (Err(_), _) => {}
        (Ok(_), PassedOnGithub::Nothing) => crate::looks::succeeded(setup, kind.name()),
    }
    let claimed = match took {
        Ok(Took::Claimed(claim)) => Ok(*claim),
        Ok(Took::Nothing(wait)) => Err(wait),
        Err(TakeFailed::Store(error)) => return Err(Error::Tracker(error)),
        Err(TakeFailed::RateLimited { until, why }) => {
            tracing::info!(
                name: "lane.take_waits_out_github",
                holder = setup.settings.holder,
                kind = kind.name(),
                until = %until,
                why,
                "lane.take_waits_out_github"
            );
            return Ok((Err(Wait::Empty), None));
        }
        Err(TakeFailed::Unanswered { said, why }) => {
            tracing::warn!(
                name: "lane.take_failed",
                holder = setup.settings.holder,
                kind = kind.name(),
                error = why,
                "lane.take_failed"
            );
            crate::looks::failed(setup, kind.name(), &why);
            let now = setup.clock.now();
            crate::outage::began(setup, &said, now);
            return Ok((Err(Wait::Empty), None));
        }
        Err(TakeFailed::Tracker(error) | TakeFailed::GithubCall(error)) => {
            tracing::warn!(
                name: "lane.take_failed",
                holder = setup.settings.holder,
                kind = kind.name(),
                error,
                "lane.take_failed"
            );
            crate::looks::failed(setup, kind.name(), &error);
            return Ok((Err(Wait::Empty), None));
        }
    };
    Ok((claimed, held_elsewhere_until))
}

pub(crate) fn record_pause(setup: &mut Setup<'_>, pause: Option<&Pause>) {
    let clock = setup.clock;
    let mut waits = LaneWaits::new(setup.store);
    let recorded = match pause {
        Some(pause) => waits
            .paused_for_usage(&setup.settings.holder, pause.until, &pause.why, || {
                clock.now()
            })
            .map(|_| ()),
        None => waits
            .end(&setup.settings.holder, WaitsOn::Usage, || clock.now())
            .map(|_| ()),
    };
    if let Err(error) = recorded {
        tracing::warn!(name: "lane.pause_not_recorded", holder = setup.settings.holder, why = %error, "lane.pause_not_recorded");
    }
}

pub fn end_waits_left_open(setup: &mut Setup<'_>) -> Result<(), Error> {
    let clock = setup.clock;
    LaneWaits::new(setup.store).end_all(&setup.settings.holder, || clock.now())?;
    Ok(())
}

pub fn usage_pause(setup: &Setup<'_>, now: Timestamp) -> Option<Pause> {
    let pause = plan_of_every_worker(setup).and_then(|plan| plan.pause(&setup.settings, now));
    longest(pause, pause_of_every_worker(setup, now))
}

pub(crate) fn tries_the_plan(setup: &Setup<'_>, now: Timestamp) -> bool {
    pause_unless_it_tries(
        plan_of_every_worker(setup),
        pause_of_every_worker(setup, now),
        &setup.settings,
        &tries_as(setup.store, &setup.settings),
        now,
    )
    .is_none()
}

fn pause_of_every_worker(setup: &Setup<'_>, now: Timestamp) -> Option<Pause> {
    std::iter::once((None, setup.worker))
        .chain(
            setup
                .named_workers
                .iter()
                .map(|(name, worker)| (Some(name.as_str()), &**worker as &dyn crate::Worker)),
        )
        .map(|(name, worker)| pause_of_worker(&setup.state_dir, NamedWorker::of(name, worker), now))
        .collect::<Option<Vec<Pause>>>()
        .and_then(|every| every.into_iter().min_by_key(|pause| pause.until))
}

fn plan_of_every_worker(setup: &Setup<'_>) -> Option<crate::Plan> {
    let plan = setup.worker.plan()?;
    setup
        .named_workers
        .values()
        .all(|worker| worker.plan() == Some(plan))
        .then_some(plan)
}

pub fn stops_claiming(
    holder: &str,
    run: &tracker::Run,
    now: Timestamp,
) -> Option<tracker::StopsClaiming> {
    let lane = tracker::lane_of_holder(holder).unwrap_or(u32::MAX);
    run.stops_claiming(lane, now)
}

pub fn finishes_waits(setup: &mut Setup<'_>, run: &tracker::Run) -> Result<bool, Error> {
    let why = stops_claiming(&setup.settings.holder, run, setup.clock.now());
    Ok(why == Some(tracker::StopsClaiming::StopTime)
        && !setup.watched.grace.past(run, setup.clock)
        && Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .any_waiting()?)
}

pub fn expected_length(setup: &Setup<'_>, kind: &str) -> Result<SignedDuration, Error> {
    expected_length_under(&setup.settings.expects, setup.store, kind)
}

pub fn expected_length_under(
    expects: &BTreeMap<String, SignedDuration>,
    store: &Store,
    kind: &str,
) -> Result<SignedDuration, Error> {
    if let Some(expected) = expects.get(kind) {
        return Ok(*expected);
    }
    Ok(tracker::median_finished_attempt(store.sql()?, kind)?.unwrap_or(DEFAULT_EXPECTED))
}

fn too_long_kinds(
    setup: &Setup<'_>,
    programs: &Programs,
    run: &tracker::Run,
    now: Timestamp,
) -> Result<Vec<String>, Error> {
    let mut kinds: BTreeSet<String> = tracker::queued_kinds(setup.store.sql()?)?
        .into_iter()
        .collect();
    kinds.extend(programs.kinds().map(str::to_owned));
    let mut too_long = Vec::new();
    for kind in kinds {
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
        "lane {} now runs with labels {}, which do not take this unit: handed back for a lane that does, without counting as a failed attempt",
        setup.settings.holder, setup.settings.labels
    );
    for claim in Tracker::new(setup.store).held_by(&setup.settings.holder)? {
        if taken.iter().any(|taken| taken.unit.id == claim.unit.id) {
            continue;
        }
        let now = setup.clock.now();
        let unit = Tracker::new(setup.store).let_go(claim.unit.id, claim.attempt, &reason, now)?;
        tracing::info!(
            name: "lane.handed_back_outside_labels",
            holder = setup.settings.holder,
            unit = claim.unit.id.0,
            attempt = claim.attempt,
            labels = %setup.settings.labels,
            state = %unit.state,
            "lane.handed_back_outside_labels"
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct NameGuard {
    file: File,
    path: PathBuf,
}

impl Drop for NameGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl NameGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn expire_lapsed(setup: &mut Setup<'_>) -> Result<Vec<Unit>, Error> {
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
) -> Result<Vec<Unit>, Error> {
    let gone = |holder: &str| match holder_gone(state_dir, holder) {
        Ok(gone) => gone,
        Err(error) => {
            tracing::warn!(name: "lane.probe_failed", holder, why = %error, "lane.probe_failed");
            false
        }
    };
    let expired = Tracker::new(store)
        .with_max_attempts(max_attempts)
        .expire(now, &gone)?;
    for ended in expired
        .iter()
        .filter(|unit| matches!(unit.state, State::Done | State::Dropped))
    {
        if let Some(fence) = tracker::fence_of(store.sql()?, ended.id)? {
            let why = format!("wf unit {} is {}", ended.id, ended.state);
            crate::draft_close::failed(store, &fence, &why, now)?;
        }
    }
    Ok(expired)
}

pub fn holder_gone(state_dir: &Path, holder: &str) -> Result<bool, Error> {
    name_free(state_dir, LANES_DIR, holder)
}

pub fn lander_gone(state_dir: &Path, branch: &str, scope: Option<&str>) -> Result<bool, Error> {
    let (under, name) = lander_lock(branch, scope);
    lock_free(name_lock(state_dir, &under, &name))
}

pub(crate) fn name_free(state_dir: &Path, under: &str, name: &str) -> Result<bool, Error> {
    lock_free(name_lock(state_dir, under, name))
}

fn lock_free(path: PathBuf) -> Result<bool, Error> {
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
    unheld(file, path)
}

fn unheld(file: File, path: PathBuf) -> Result<bool, Error> {
    match file.try_lock_shared() {
        Ok(()) => {
            drop(NameGuard { file, path });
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

pub(crate) fn name_lock(state_dir: &Path, under: &str, holder: &str) -> PathBuf {
    state_dir.join(under).join(format!("{holder}.lock"))
}

pub const HOLD_TRIES: u32 = 10;
pub const HOLD_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(20);

pub fn hold_name(state_dir: &Path, holder: &str) -> Result<NameGuard, Error> {
    hold(state_dir, LANES_DIR, holder)
}

pub const SESSIONS_DIR: &str = "sessions";

pub fn hold_session(state_dir: &Path, holder: &str) -> Result<NameGuard, Error> {
    hold(state_dir, SESSIONS_DIR, holder)
}

pub fn session_is_served(state_dir: &Path, holder: &str) -> Result<bool, Error> {
    Ok(!name_free(state_dir, SESSIONS_DIR, holder)?)
}

pub const KEEPERS_DIR: &str = "keepers";

pub fn hold_keeper(state_dir: &Path) -> Result<NameGuard, Error> {
    hold(state_dir, KEEPERS_DIR, "keeper")
}

pub fn hold_stack_lander(state_dir: &Path, branch: &str) -> Result<NameGuard, Error> {
    let under = crate::stack_lander::STACK_LANDER_DIR;
    hold(state_dir, under, &branch.replace('/', "%2F")).map_err(|error| match error {
        Error::NameTaken { .. } => Error::StackLanderTaken {
            branch: branch.to_owned(),
        },
        other => other,
    })
}

fn lander_lock(branch: &str, scope: Option<&str>) -> (String, String) {
    let branch = branch.replace('/', "%2F");
    match scope {
        None => (String::from(LANDERS_DIR), branch),
        Some(scope) => (format!("{LANDERS_DIR}/{branch}"), scope.to_owned()),
    }
}

pub fn hold_lander(
    state_dir: &Path,
    branch: &str,
    scope: Option<&str>,
) -> Result<NameGuard, Error> {
    let (under, name) = lander_lock(branch, scope);
    hold(state_dir, &under, &name).map_err(|error| match (error, scope) {
        (Error::NameTaken { .. }, None) => Error::LanderTaken {
            branch: branch.to_owned(),
        },
        (Error::NameTaken { .. }, Some(scope)) => Error::ScopeLanderTaken {
            branch: branch.to_owned(),
            scope: scope.to_owned(),
        },
        (other, _) => other,
    })
}

pub(crate) fn hold(state_dir: &Path, under: &str, holder: &str) -> Result<NameGuard, Error> {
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
            Ok(()) => return Ok(NameGuard { file, path }),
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
    use machines::unit::State;
    use tracker::{Unit, UnitId};

    use super::{
        CheckRunTag, SessionCopyTag, SessionJobTag, StepTag, being_landed, live, work_tree_of,
    };

    #[test]
    fn dropping_a_name_guard_releases_the_lock_even_with_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let held = super::hold_name(dir.path(), "night").unwrap();
        let inherited = held.file.try_clone().unwrap();
        drop(held);
        assert!(
            super::holder_gone(dir.path(), "night").unwrap(),
            "unlock the name when the guard drops even if a child still has the file open"
        );
        drop(inherited);
    }

    #[test]
    fn a_probe_of_a_name_releases_the_lock_even_with_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("night.lock");
        let probed = std::fs::File::create(&path).unwrap();
        let inherited = probed.try_clone().unwrap();
        assert!(super::unheld(probed, path.clone()).unwrap());
        std::fs::File::open(&path)
            .unwrap()
            .try_lock()
            .expect("unlock the name when the probe ends even if a child still has the file open");
        drop(inherited);
    }

    #[test]
    fn a_job_under_any_tag_of_an_attempt_holds_its_unit_back_while_it_is_not_final() {
        use machines::Machine;
        use strum::IntoEnumIterator;
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let mut tracker = tracker::Tracker::new(&mut store);
        let at = Timestamp::UNIX_EPOCH;
        let unit = tracker.add("held", "", "unit", at).unwrap();
        let claim = tracker
            .claim("lane", jiff::SignedDuration::from_mins(1), at)
            .unwrap()
            .unwrap();
        tracker.release(unit, claim.attempt, "", at).unwrap();
        let tags = [
            crate::step_tag(unit, claim.attempt, 4),
            CheckRunTag::of_check(unit, claim.attempt, 9, 0) + "1",
            SessionJobTag::of_offered(unit, claim.attempt, 9, 0) + "1",
            crate::session_build::SessionBuildTag::of_key(unit, claim.attempt, 9, "k") + "1",
            SessionCopyTag::of_session((unit, claim.attempt, 9)) + "1",
        ];
        let mut id = 0;
        for tag in &tags {
            for state in machines::job::State::iter() {
                id += 1;
                store.sql().unwrap().execute("DELETE FROM job", []).unwrap();
                store
                    .sql()
                    .unwrap()
                    .execute(
                        "INSERT INTO job (id, name, tag, state, spec, launched_at) VALUES (?1, ?2, ?3, ?4, '{}', 0)",
                        rusqlite::params![id, format!("job-{id}"), tag, state.to_string()],
                    )
                    .unwrap();
                let held = !tracker::Tracker::new(&mut store)
                    .left_running()
                    .unwrap()
                    .is_empty();
                assert_eq!(
                    held,
                    !state.is_final(),
                    "a job tagged {tag} in state {state}: the claim rule in tracker's needs.rs reads a job as live by its state and its tag's prefix t<unit>.a<attempt>., so a new tag or job state must keep to both"
                );
            }
        }
    }

    fn known(state: State, attempt: u32) -> Vec<Unit> {
        vec![Unit {
            id: UnitId(5),
            title: String::from("t"),
            body: String::new(),
            kind: String::from("unit"),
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
    fn what_another_lane_made_after_tidy_read_the_units_is_kept() {
        assert!(live(&known(State::Queued, 0), UnitId(5), 1));
        assert!(live(&[], UnitId(5), 1));
        assert!(!live(&known(State::Queued, 1), UnitId(5), 1));
        assert!(!live(&known(State::Claimed, 2), UnitId(5), 1));
        assert!(being_landed(&known(State::ReadyToLand, 1), UnitId(5), 1));
        assert!(being_landed(&known(State::Claimed, 0), UnitId(5), 1));
        assert!(!being_landed(&known(State::Done, 1), UnitId(5), 1));
    }

    #[test]
    fn a_check_run_tag_reads_back_and_is_never_taken_for_a_step() {
        let tag = CheckRunTag {
            unit: UnitId(12),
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
                .starts_with(&CheckRunTag::of_check(UnitId(12), 3, 40, 1))
        );
        assert!(
            !tag.to_string()
                .starts_with(&CheckRunTag::of_check(UnitId(12), 3, 4, 1))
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
    fn a_step_tag_and_a_work_tree_name_read_back_as_unit_and_attempt() {
        assert_eq!(
            StepTag::parse("t12.a3.s7"),
            Some(StepTag {
                unit: UnitId(12),
                attempt: 3,
                seq: 7
            })
        );
        for bad in ["", "t1.a2", "x1.a2.s3", "t1.a2.s"] {
            assert_eq!(StepTag::parse(bad), None, "{bad}");
        }
        assert_eq!(StepTag::parse("t12.a3.e40.c1.r2"), None);
        assert_eq!(work_tree_of("unit-4-a2"), Some((UnitId(4), 2)));
        assert_eq!(work_tree_of("unit-4"), None);
        assert_eq!(work_tree_of("notes"), None);
        let state_dir = std::path::Path::new("/made/up/state");
        let tree = crate::work_tree(state_dir, UnitId(4), 2);
        assert_eq!(crate::state_dir_of(&tree), Some(state_dir));
        for other in [
            state_dir.join(crate::WORK_DIR).join("notes"),
            crate::landing_tree(state_dir, UnitId(4), 2),
        ] {
            assert_eq!(crate::state_dir_of(&other), None, "{}", other.display());
        }
        assert_eq!(
            super::unit_of_ref("refs/wf/candidate/t12.a3"),
            Some(UnitId(12))
        );
        assert_eq!(super::unit_of_ref("refs/wf/start/t9"), Some(UnitId(9)));
        assert_eq!(super::unit_of_ref("refs/wf/start/9"), None);
        assert_eq!(super::unit_of_ref("refs/heads/main"), None);
    }
}
