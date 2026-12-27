use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs};
use machines::Machine;
use machines::unit::{State, holds_a_candidate, is_held};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{
    Claim, HeldByLevel, LaneWaits, QueueCap, Resume, Tracker, Unit, UnitId, Wait, WaitsOn,
};

use crate::claim_hold::{ClaimHolds, claim_holds};
use crate::ending::EndedBy;
use crate::git::Git;
use crate::idle_log::{
    IdleLog, Idles, idles, idles_through_a_recorded_pause, none_ready_under_other_labels,
    ready_under_other_labels, took,
};
use crate::issues::{Listed, PassedOver};
use crate::left_behind::{
    Look, TreeKept, left_places, left_trees, open_sessions, remove_left_trees,
};
use crate::missing_program::{NamedWorker, pause_of_worker};
use crate::plan_try::{give_back, longest, pause_unless_it_tries, tries_as};
use crate::restart::says_it_looked;
use crate::review::REVIEW_STEP;
use crate::run::{Settled, run};
use crate::session::SESSION_STEP;
use crate::session_build::SessionBuildTag;
use crate::session_jobs::kept_by_waits_anywhere;
use crate::start::stop_started_jobs_past_their_limit;
use crate::take::{InLine, LaneKind, PassedOnGithub, Take, TakeFailed, Took, in_line};
use crate::tools::SESSION_ENDED;
use crate::usage::{Pause, Plan, PlanWithLevel, USAGE_RECHECK};
use crate::workspace::hold_trees;
use crate::{Cx, DEFAULT_EXPECTED, Error, LANE_ACTOR, Outcome, Program, Setup, Stop};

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
    WithoutWaiting,
    UntilEmpty,
    Forever { idle: SignedDuration },
}

impl Mode {
    pub(crate) fn takes_one(self) -> bool {
        matches!(self, Mode::Once | Mode::WithoutWaiting)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tidied {
    pub stopped: Vec<JobId>,
    pub removed: Vec<PathBuf>,
    pub deleted_refs: Vec<String>,
    pub builds: crate::entries::Pruned,
    pub gave_back: Vec<PathBuf>,
    pub outputs_cut: jobs::OutputsCut,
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

pub(crate) fn being_landed(units: &[Unit], unit: UnitId, attempt: u32) -> bool {
    newer_than_known(units, unit, attempt)
        || units.iter().any(|found| {
            found.id == unit && found.attempt == attempt && holds_a_candidate(found.state)
        })
}

pub fn tidy(setup: &mut Setup<'_>) -> Result<Tidied, Error> {
    let now = setup.clock.now();
    crate::draft_close::tidy(setup, now)?;
    crate::claim_confirm::tidy(setup, now)?;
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
    tidied.outputs_cut = crate::old_outputs::cut_old_outputs(
        setup.store,
        &setup.state_dir,
        &setup.settings.job_outputs_kept,
        now,
    )?;
    let mut places = left_places(&setup.state_dir, &units, &open_sessions)?;
    if !places.is_empty() {
        let look = Look::now(setup.store, setup.os)?;
        places.retain(|place| !look.uses(place));
    }
    for place in places {
        place.remove(&setup.repo.root)?;
        tidied.removed.push(place.path());
    }
    let git = Git::limited_to(setup.settings.git_limit);
    let last_look = setup.watched.refs.take();
    let trees = hold_trees(&setup.state_dir)?;
    if !left_trees(&setup.state_dir, &units)?.is_empty() {
        let swept = remove_left_trees(
            setup.store,
            setup.os,
            &setup.state_dir,
            &setup.repo.root,
            &git,
            &trees,
        )?;
        tidied.removed.extend(swept.removed);
        if let Some(error) = swept.kept.into_iter().find_map(TreeKept::failure) {
            return Err(error);
        }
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
    took(setup, claim);
    says_it_looked(setup);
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
    pub(crate) idle: IdleLog,
    grace: crate::keeper::GraceWatch,
    pub(crate) no_old_spelling_at_start: bool,
    pub(crate) refs: Option<crate::unit_refs::NothingToDelete>,
    pub(crate) found_nothing: bool,
}

impl Watched {
    pub fn found_nothing(&self) -> bool {
        self.found_nothing
    }
}

#[derive(Debug)]
struct Quiet {
    until: Timestamp,
    in_line: InLine,
    kind: String,
    labels: tracker::LabelFilter,
    mine: bool,
}

pub fn work(setup: &mut Setup<'_>, programs: &Programs, mode: Mode) -> Result<Vec<Settled>, Error> {
    let settled = work_in(setup, programs, mode)?;
    says_it_looked(setup);
    Ok(settled)
}

fn work_in(setup: &mut Setup<'_>, programs: &Programs, mode: Mode) -> Result<Vec<Settled>, Error> {
    let span = tracing::info_span!("lane", holder = setup.settings.holder);
    let _entered = span.enter();
    crate::old_spelling::refuse_work_under_the_old_spelling(setup)?;
    setup.watched.found_nothing = false;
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
            if mode.takes_one() {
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
            let why = tracker::why_it_stops(run, why);
            idles(
                setup,
                Idles::StopsClaiming {
                    run: run.id,
                    why: &why,
                },
            );
            return Ok(settled);
        }
        let held = if only_finishes_waits {
            None
        } else {
            claimable_under_a_hold(setup, now)?
        };
        let pause = match usage_pause(setup, now)? {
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
        let works_on = build_of_a_kept_lane(setup)?;
        let resumed = Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .working_on(works_on)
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
                if mode.takes_one() {
                    return Ok(settled);
                }
                continue;
            }
            Resume::ReadyUnderOtherLabels { ready } => ready_under_other_labels(setup, ready),
            Resume::NoneReady => none_ready_under_other_labels(setup),
            Resume::RunMoves { to } => {
                if waits_to_be_replaced(setup, &Wait::RunMoves { to }, mode) {
                    continue;
                }
                return Ok(settled);
            }
        }
        if only_finishes_waits {
            idles(setup, Idles::FinishesWaits);
            match mode {
                Mode::Once | Mode::WithoutWaiting => return Ok(settled),
                Mode::Forever { idle } => poll_after(setup, idle),
                Mode::UntilEmpty => poll_after(setup, setup.settings.poll),
            }
            continue;
        }
        if let Some(held) = held.as_ref().filter(|held| held.claimable.is_empty()) {
            idles(setup, Idles::ClaimsHeld(&held.holds));
            if waits_out_the_hold(setup, &held.holds, mode) {
                continue;
            }
            return Ok(settled);
        }
        let tries = pause.is_some() && tries_the_plan(setup, now)?;
        let kind = setup.kind.clone().unwrap_or_else(LaneKind::queue);
        let levels = own_levels(setup, now)?;
        let among = held.as_ref().map(|held| held.claimable.as_slice());
        let pause = pause.filter(|_| !tries);
        if let Some(pause) = &pause
            && !looks_past_the_pause(setup, &kind, &levels, among, now)?
        {
            idles_through_a_recorded_pause(setup);
            if waits_out_a_pause(setup, pause.until, now, mode) {
                continue;
            }
            return Ok(settled);
        }
        if let Some(outage) = crate::outage::outage(setup, now) {
            let (until, why) = (outage.until, outage.why.as_str());
            idles(setup, Idles::WaitsOutAnOutage { until, why });
            give_back(setup);
            poll_after(setup, outage.look_again_after);
            continue;
        }
        let too_long = match &run {
            Some(run) => too_long_kinds(setup, programs, run, now)?,
            None => Vec::new(),
        };
        let mine = run.as_ref().is_some_and(|run| run.mine);
        let in_line = in_line(setup.store, now)?;
        let (claimed, nothing_because) = match &setup.watched.quiet {
            Some(quiet)
                if quiet.until > now
                    && held.is_none()
                    && quiet.in_line == in_line
                    && quiet.kind == kind.name()
                    && quiet.mine == mine
                    && quiet.labels == setup.settings.labels =>
            {
                let until = quiet.until;
                (Err(Wait::Empty), NothingBecause::HeldElsewhere { until })
            }
            _ => {
                let queue_cap = QueueCap::of(run.as_ref(), setup.settings.queue_cap);
                let looks_for_the_run = run
                    .as_ref()
                    .filter(|run| match &held {
                        None => run.until_empty,
                        Some(held) => {
                            held.holds.by_finish.is_some() && !held.holds.any_but_the_finish()
                        }
                    })
                    .map(|run| {
                        let look = tracker::Runs::new(setup.store).begin_look(now)?;
                        Ok::<_, Error>((run.id, look))
                    })
                    .transpose()?;
                let Looked {
                    claimed,
                    nothing_because,
                    found_nothing,
                } = take_next(
                    setup,
                    &kind,
                    mine,
                    (too_long, among, queue_cap, &levels),
                    now,
                )?;
                if found_nothing
                    && let Some((run, look)) = &looks_for_the_run
                    && let Some(seat) = tracker::lane_of_holder(&setup.settings.holder)
                {
                    tracker::Runs::new(setup.store).found_nothing_to_do(*run, seat, look)?;
                }
                setup.watched.quiet = match &nothing_because {
                    NothingBecause::HeldElsewhere { until } => Some(Quiet {
                        until: *until,
                        in_line,
                        kind: kind.name().to_owned(),
                        labels: setup.settings.labels.clone(),
                        mine,
                    }),
                    _ => None,
                };
                (claimed, nothing_because)
            }
        };
        if claimed.is_ok() && (tries || pause.is_some()) {
            record_pause(setup, None);
        } else if tries {
            give_back(setup);
        }
        if let Err(moves @ Wait::RunMoves { .. }) = &claimed {
            if waits_to_be_replaced(setup, moves, mode) {
                continue;
            }
            return Ok(settled);
        }
        if let (Err(_), Some(pause)) = (&claimed, &pause) {
            match nothing_because.failed(kind.name()) {
                Some(failed) => idles(setup, failed),
                None => idles_through_a_recorded_pause(setup),
            }
            if waits_out_a_pause(setup, pause.until, now, mode) {
                continue;
            }
            return Ok(settled);
        }
        if let (Err(_), Some(held)) = (&claimed, &held) {
            let failed = nothing_because.failed(kind.name());
            idles(setup, failed.unwrap_or(Idles::ClaimsHeld(&held.holds)));
            if waits_out_the_hold(setup, &held.holds, mode) {
                continue;
            }
            return Ok(settled);
        }
        if let Err(Wait::Empty) = &claimed {
            idles(setup, nothing_because.idles(kind.name()));
        }
        match (claimed, mode) {
            (Err(wait @ Wait::UnderTheirLevel { .. }), _) => {
                idles(setup, Idles::UnderTheirLevel(&wait));
                let look_again = match mode {
                    Mode::Forever { idle } => idle.min(USAGE_RECHECK),
                    Mode::Once | Mode::WithoutWaiting => return Ok(settled),
                    Mode::UntilEmpty => setup.settings.poll,
                };
                poll_after(setup, look_again);
            }
            (Ok(claim), Mode::Once | Mode::WithoutWaiting) => {
                settled.push(work_one(setup, programs, &claim));
                return Ok(settled);
            }
            (Err(wait), Mode::WithoutWaiting) => {
                tracing::info!(name: "lane.claims_nothing_now", holder = setup.settings.holder, waits = %wait, "lane.claims_nothing_now");
                return Ok(settled);
            }
            (Ok(claim), _) => settled.push(work_one(setup, programs, &claim)),
            (Err(Wait::Empty | Wait::RunMoves { .. }), Mode::Once | Mode::UntilEmpty) => {
                return Ok(settled);
            }
            (Err(Wait::Empty | Wait::RunMoves { .. }), Mode::Forever { idle }) => {
                setup.clock.sleep(idle)
            }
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
                idles(setup, Idles::QueueFull(&wait));
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::QueueFullOnTheOwner { .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(
                    setup,
                    if wait.waits_on_others() {
                        Idles::QueueFull(&wait)
                    } else {
                        Idles::BlockedOnOwner(&wait)
                    },
                );
                return Ok(settled);
            }
            (Err(wait @ Wait::QueueFull { .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::QueueFull(&wait));
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::Blocked { .. }), Mode::Forever { idle }) => {
                idles(setup, Idles::Blocked(&wait));
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::Blocked { in_flight: 0, .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::BlockedOnOwner(&wait));
                return Ok(settled);
            }
            (Err(wait @ Wait::Blocked { .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::Blocked(&wait));
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::LeftRunning { .. }), mode) => {
                idles(setup, Idles::LeftRunning(&wait));
                let wait = match mode {
                    Mode::Forever { idle } => idle,
                    Mode::Once | Mode::WithoutWaiting | Mode::UntilEmpty => setup.settings.poll,
                };
                poll_after(setup, wait);
            }
            (Err(Wait::OnlyOtherLabels { queued }), Mode::Forever { idle }) => {
                idles(setup, Idles::OnlyOtherLabels { queued });
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::Waiting { moving: 0, .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(
                    setup,
                    if wait.waits_on_others() {
                        Idles::Waiting(&wait)
                    } else {
                        Idles::BlockedOnOwner(&wait)
                    },
                );
                return Ok(settled);
            }
            (Err(wait @ Wait::Waiting { .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::Waiting(&wait));
                poll_after(setup, setup.settings.poll);
            }
            (Err(wait @ Wait::Waiting { .. }), Mode::Forever { idle }) => {
                idles(setup, Idles::Waiting(&wait));
                poll_after(setup, idle);
            }
            (Err(wait @ Wait::NothingFits { .. }), Mode::Forever { idle }) => {
                idles(setup, Idles::NothingFits(&wait));
                setup.clock.sleep(idle);
            }
            (Err(wait @ Wait::NothingFits { .. }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::NothingFits(&wait));
                return Ok(settled);
            }
            (Err(Wait::OnlyOtherLabels { queued }), Mode::Once | Mode::UntilEmpty) => {
                idles(setup, Idles::OnlyOtherLabels { queued });
                return Ok(settled);
            }
        }
    }
}

fn waits_out_a_pause(setup: &mut Setup<'_>, until: Timestamp, now: Timestamp, mode: Mode) -> bool {
    let wake = until
        .duration_since(now)
        .min(USAGE_RECHECK)
        .max(SignedDuration::from_secs(1));
    poll_after(setup, wake);
    match mode {
        Mode::Forever { .. } => true,
        Mode::Once | Mode::WithoutWaiting | Mode::UntilEmpty => false,
    }
}

fn looks_past_the_pause(
    setup: &mut Setup<'_>,
    kind: &LaneKind,
    levels: &HeldByLevel,
    among: Option<&[UnitId]>,
    now: Timestamp,
) -> Result<bool, Error> {
    if !levels.lets_one_start_that_has_its_own() || paused_at_any_level(setup, now) {
        return Ok(false);
    }
    let lists_a_kind_that_starts = !kind.takes_only_queued_units()
        && among.is_none()
        && levels.kinds.iter().any(|(starts, held)| {
            held.is_none() && kind.unit_kinds().is_none_or(|kinds| kinds.contains(starts))
        });
    Ok(lists_a_kind_that_starts
        || Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .with_only_units(among)
            .with_only_kinds(kind.unit_kinds())
            .with_held_by_level(levels)
            .has_a_unit_its_level_lets_start(now)?)
}

struct UnderAHold {
    holds: ClaimHolds,
    claimable: Vec<UnitId>,
}

fn claimable_under_a_hold(
    setup: &mut Setup<'_>,
    now: Timestamp,
) -> Result<Option<UnderAHold>, Error> {
    let open_run = tracker::Runs::new(setup.store).open_run()?;
    let holds = claim_holds(
        &setup.state_dir,
        open_run.as_ref(),
        now,
        &setup.clock.zone(),
    );
    if !holds.any() {
        return Ok(None);
    }
    let claimable = claimable_through(setup.store, &holds, now)?;
    Ok(Some(UnderAHold {
        holds,
        claimable: claimable.into_iter().collect(),
    }))
}

pub fn claimable_through(
    store: &mut Store,
    holds: &ClaimHolds,
    now: Timestamp,
) -> Result<BTreeSet<UnitId>, Error> {
    let tracker = Tracker::new(store);
    let mut claimable = tracker.claimable(now)?;
    if holds.by_finish.is_some() {
        let to_finish = tracker.claimable_to_finish(now)?;
        claimable.retain(|unit| to_finish.contains(unit));
    }
    if holds.by_up.is_some() {
        let awaited = tracker.queued_for_work_in_flight(now)?;
        claimable.retain(|unit| awaited.contains(unit));
    }
    if holds.by_hand.is_some() || holds.by_hours.is_some() {
        let started = tracker.queued_and_started_before(now)?;
        claimable.retain(|unit| started.contains(unit));
    }
    Ok(claimable)
}

fn waits_out_the_hold(setup: &mut Setup<'_>, holds: &ClaimHolds, mode: Mode) -> bool {
    let wait = match mode {
        Mode::Once | Mode::WithoutWaiting => return false,
        Mode::UntilEmpty => setup.settings.poll,
        Mode::Forever { idle } => holds.look_again_after(idle, setup.clock.now()),
    };
    poll_after(setup, wait);
    true
}

fn build_of_a_kept_lane(setup: &Setup<'_>) -> Result<Option<os::Build>, Error> {
    Ok(match setup.settings.run {
        Some(_) => Some(setup.settings.build.build()?),
        None => None,
    })
}

fn waits_to_be_replaced(setup: &mut Setup<'_>, moves: &Wait, mode: Mode) -> bool {
    idles(setup, Idles::RunMoves(moves));
    let wait = match mode {
        Mode::Once | Mode::WithoutWaiting => return false,
        Mode::UntilEmpty => setup.settings.poll,
        Mode::Forever { idle } => idle,
    };
    poll_after(setup, wait);
    true
}

#[derive(Debug)]
enum NothingBecause {
    HeldElsewhere { until: Timestamp },
    NothingListed,
    ApprovedByOthers { count: usize },
    RateLimited { until: Timestamp, why: String },
    Unanswered { why: String },
    TakeFailed { error: String },
}

impl NothingBecause {
    fn failed<'w>(&'w self, kind: &'w str) -> Option<Idles<'w>> {
        Some(match self {
            NothingBecause::HeldElsewhere { .. }
            | NothingBecause::NothingListed
            | NothingBecause::ApprovedByOthers { .. } => return None,
            NothingBecause::RateLimited { until, why } => Idles::TakeWaitsOutGithub {
                kind,
                until: *until,
                why,
            },
            NothingBecause::Unanswered { why: error } => Idles::TakeUnanswered { kind, error },
            NothingBecause::TakeFailed { error } => Idles::TakeFailed { kind, error },
        })
    }

    fn idles<'w>(&'w self, kind: &'w str) -> Idles<'w> {
        self.failed(kind).unwrap_or(match self {
            NothingBecause::HeldElsewhere { until } => {
                Idles::EveryListedIssueHeldElsewhere { until: *until }
            }
            NothingBecause::ApprovedByOthers { count } => Idles::ApprovedByOthers { count: *count },
            _ => Idles::NothingToTake,
        })
    }
}

struct Looked {
    claimed: Result<Claim, Wait>,
    nothing_because: NothingBecause,
    found_nothing: bool,
}

impl Looked {
    fn failed(nothing_because: NothingBecause) -> Looked {
        Looked {
            claimed: Err(Wait::Empty),
            nothing_because,
            found_nothing: false,
        }
    }
}

fn leaves_nothing_to_take(wait: &Wait) -> bool {
    match wait {
        Wait::Empty
        | Wait::OnlyOtherLabels { .. }
        | Wait::Blocked { .. }
        | Wait::Waiting { .. } => true,
        Wait::QueueFull { .. }
        | Wait::QueueFullOnTheOwner { .. }
        | Wait::NothingFits { .. }
        | Wait::UnderTheirLevel { .. }
        | Wait::RunMoves { .. }
        | Wait::LeftRunning { .. } => false,
    }
}

fn take_next(
    setup: &mut Setup<'_>,
    kind: &LaneKind,
    mine: bool,
    (too_long, among, queue_cap, levels): (Vec<String>, Option<&[UnitId]>, QueueCap, &HeldByLevel),
    now: Timestamp,
) -> Result<Looked, Error> {
    setup.watched.passed_over.retain(|_, until| *until > now);
    let gh = setup.settings.gh.impatient();
    let works_on = build_of_a_kept_lane(setup)?;
    let mut take = Take {
        store: setup.store,
        holder: &setup.settings.holder,
        ttl: setup.settings.lease_ttl,
        now,
        labels: &setup.settings.labels,
        max_attempts: setup.settings.max_attempts,
        queue_cap,
        too_long: too_long.clone(),
        among,
        works_on,
        held_by_level: levels.clone(),
        new_under_their_level: BTreeMap::new(),
        repo: &setup.repo,
        git_limit: setup.settings.git_limit,
        gh: &gh,
        brings: None,
        only_key: None,
        passed_over: Some((&mut setup.watched.passed_over, setup.clock)),
        listed: Listed::default(),
        approved_by_others: mine.then(Default::default),
        passed_on_github: PassedOnGithub::default(),
        passed_over_a_queued_issue: false,
        notice: String::new(),
    };
    let span = tracing::info_span!("take", kind = kind.name(), holder = setup.settings.holder);
    let _entered = span.enter();
    let full_before_looking_outside = if kind.takes_only_queued_units() {
        None
    } else {
        take.landing_queue_full()?
    };
    let (took, read_everything) =
        crate::unread::reads_everything(|| match full_before_looking_outside {
            Some(full) => Ok(Took::Nothing(full)),
            None => kind.take(&mut take),
        });
    let mut passed_over = std::mem::take(&mut take.new_under_their_level);
    let queued = Tracker::new(take.store)
        .with_labels(take.labels.clone())
        .with_too_long(too_long)
        .with_only_units(among)
        .with_only_kinds(kind.unit_kinds())
        .with_held_by_level(levels)
        .passed_over_for_level(now)?;
    passed_over.extend(crate::idle_log::by_name(queued));
    let took = match (took, passed_over.values().next()) {
        (Ok(Took::Nothing(wait)), Some(why)) if leaves_nothing_to_take(&wait) => {
            Ok(Took::Nothing(Wait::UnderTheirLevel {
                queued: u32::try_from(passed_over.len()).unwrap_or(u32::MAX),
                why: why.clone(),
            }))
        }
        (took, _) => took,
    };
    let held_elsewhere_until = match &took {
        Ok(Took::Nothing(Wait::Empty)) => take.listed().every_one_held_elsewhere_until(),
        _ => None,
    };
    let others = take
        .approved_by_others
        .as_ref()
        .map_or(0, |numbers| numbers.len());
    let passed_on_github = std::mem::take(&mut take.passed_on_github);
    let passed_over_a_queued_issue = take.passed_over_a_queued_issue;
    let found_nothing = read_everything
        && passed_on_github == PassedOnGithub::Nothing
        && matches!(&took, Ok(Took::Nothing(wait)) if leaves_nothing_to_take(wait));
    match (&took, passed_on_github) {
        (Ok(Took::Nothing(_)), PassedOnGithub::Failed { why }) => {
            crate::looks::failed(setup, kind.name(), &why);
        }
        (Ok(Took::Nothing(Wait::QueueFull { .. } | Wait::QueueFullOnTheOwner { .. })), _)
        | (Ok(_), PassedOnGithub::Unasked | PassedOnGithub::Failed { .. })
        | (Err(_), _) => {}
        (Ok(_), PassedOnGithub::Nothing) => crate::looks::succeeded(setup, kind.name()),
    }
    crate::idle_log::passed_over_for_level(setup, &passed_over);
    let claimed = match took {
        Ok(Took::Claimed(claim)) => Ok(*claim),
        Ok(Took::Nothing(wait)) => Err(wait),
        Err(TakeFailed::Store(error)) => return Err(Error::Tracker(error)),
        Err(TakeFailed::RateLimited { until, why }) => {
            return Ok(Looked::failed(NothingBecause::RateLimited { until, why }));
        }
        Err(TakeFailed::Unanswered { said, why }) => {
            crate::looks::failed(setup, kind.name(), &why);
            let now = setup.clock.now();
            crate::outage::began(setup, &said, now);
            return Ok(Looked::failed(NothingBecause::Unanswered { why }));
        }
        Err(TakeFailed::Tracker(error) | TakeFailed::GithubCall(error)) => {
            crate::looks::failed(setup, kind.name(), &error);
            return Ok(Looked::failed(NothingBecause::TakeFailed { error }));
        }
    };
    setup.watched.found_nothing = matches!(claimed, Err(Wait::Empty))
        && others == 0
        && held_elsewhere_until.is_none()
        && !passed_over_a_queued_issue;
    let nothing_because = match held_elsewhere_until {
        Some(until) => NothingBecause::HeldElsewhere { until },
        None if others > 0 => NothingBecause::ApprovedByOthers { count: others },
        None => NothingBecause::NothingListed,
    };
    Ok(Looked {
        claimed,
        nothing_because,
        found_nothing,
    })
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

pub fn usage_pause(setup: &Setup<'_>, now: Timestamp) -> Result<Option<Pause>, Error> {
    let pause = plan_of_every_worker(setup)?.and_then(|plan| plan.pause(&setup.settings, now));
    Ok(longest(pause, pause_of_every_worker(setup, now)))
}

pub(crate) fn tries_the_plan(setup: &Setup<'_>, now: Timestamp) -> Result<bool, Error> {
    let tries = pause_unless_it_tries(
        plan_of_every_worker(setup)?.as_ref(),
        pause_of_every_worker(setup, now),
        &setup.settings,
        &tries_as(setup.store, &setup.settings),
        now,
    )
    .is_none();
    Ok(tries)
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

pub(crate) fn own_levels(setup: &Setup<'_>, now: Timestamp) -> Result<HeldByLevel, Error> {
    let Some((plan, base)) = plan_every_worker_uses(setup).zip(setup.settings.usage_file.as_ref())
    else {
        return Ok(HeldByLevel::default());
    };
    let levels = plan.held_by_level(setup.store, base, setup.settings.pause_below, now)?;
    Ok(match levels.any_has_its_own() {
        true => levels,
        false => HeldByLevel::default(),
    })
}

pub(crate) fn paused_at_any_level(setup: &Setup<'_>, now: Timestamp) -> bool {
    let at_level_0 = plan_every_worker_uses(setup).map(|plan| PlanWithLevel {
        plan,
        level: 0.into(),
    });
    at_level_0
        .and_then(|plan| plan.pause(&setup.settings, now))
        .or_else(|| pause_of_every_worker(setup, now))
        .is_some()
}

fn plan_every_worker_uses(setup: &Setup<'_>) -> Option<Plan> {
    let named = setup.named_workers.values().map(|worker| worker.plan());
    Plan::of_every_worker(std::iter::once(setup.worker.plan()).chain(named))
}

fn plan_of_every_worker(setup: &Setup<'_>) -> Result<Option<PlanWithLevel>, Error> {
    Ok(plan_every_worker_uses(setup)
        .map(|plan| plan.with_level(setup.store, setup.settings.pause_below))
        .transpose()?)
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
    let now = setup.clock.now();
    let why = stops_claiming(&setup.settings.holder, run, now);
    Ok(why == Some(tracker::StopsClaiming::StopTime)
        && !setup.watched.grace.past(run, setup.clock)
        && Tracker::new(setup.store)
            .with_labels(setup.settings.labels.clone())
            .any_waiting_to_finish(run, now)?)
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

pub fn too_long_kinds(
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
        let unit = Tracker::new(setup.store).let_go_with_cause(
            claim.unit.id,
            claim.attempt,
            &reason,
            EndedBy::OutsideLabels.into(),
            now,
        )?;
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

pub fn sees_a_lander(state_dir: &Path, branch: &str, scope: Option<&str>) -> Result<bool, Error> {
    let (under, name) = lander_lock(branch, scope);
    let path = name_lock(state_dir, &under, &name);
    match os::read_flock_holders(&path) {
        Ok(seen) => Ok(!seen.holding.is_empty() || !seen.holding_or_waiting.is_empty()),
        Err(source) => Err(Error::Io {
            what: "read who holds",
            path,
            source,
        }),
    }
}

pub(crate) fn any_lander_runs(state_dir: &Path) -> Result<bool, Error> {
    let mut dirs = vec![state_dir.join(LANDERS_DIR)];
    while let Some(dir) = dirs.pop() {
        let read = |source| Error::Io {
            what: "read",
            path: dir.clone(),
            source,
        };
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(read(source)),
        };
        for listed in listing {
            let path = listed.map_err(read)?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if !lock_free(path)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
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

fn stack_lander_lock(branch: &str) -> (&'static str, String) {
    (
        crate::stack_lander::STACK_LANDER_DIR,
        branch.replace('/', "%2F"),
    )
}

pub fn stack_lander_gone(state_dir: &Path, branch: &str) -> Result<bool, Error> {
    let (under, name) = stack_lander_lock(branch);
    name_free(state_dir, under, &name)
}

pub fn hold_stack_lander(state_dir: &Path, branch: &str) -> Result<NameGuard, Error> {
    let (under, name) = stack_lander_lock(branch);
    hold(state_dir, under, &name).map_err(|error| match error {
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
            requeued_at_work: false,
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
