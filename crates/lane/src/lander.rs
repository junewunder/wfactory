pub(crate) mod stacks;

use serde::Deserialize;
use tracker::{CandidateId, LanderTakes, Taken, Tracker, Unit, UnitId};

use crate::check::{Check, Checked};
use crate::git::Git;
use crate::idle_log::{by_name, passed_over_for_level};
use crate::land::{Landed, Refusal};
use crate::lander::stacks::{Arranged, Together};
use crate::lander_of::LanderOf;
use crate::plan_try::give_back;
use crate::preview::{Fate, fate_of_end, fate_reached};
use crate::restart::says_it_looked;
use crate::review::Reviewed;
use crate::scope::Scopes;
use crate::session::{Candidate, SaidRecord};
use crate::usage::{USAGE_RECHECK, Unserved};
use crate::work::{
    Mode, expire_lapsed, own_levels, paused_at_any_level, record_pause, tidy, tries_the_plan,
    usage_pause,
};
use crate::workspace::{Workspace, hold_trees, remove_work_tree};
use crate::{Cx, Error, Setup, Stop, base_tree, candidate_ref, landing_tree, unit_branch};

pub const LANDER_HOLDER: &str = tracker::LANDER_ACTOR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub unit: Unit,
    pub attempt: u32,
    pub candidate: CandidateId,
    pub commit: String,
    pub checked: Checked,
    pub checks: Vec<Check>,
    pub scope: Option<String>,
    pub(crate) steps_from: u32,
}

#[derive(Deserialize)]
struct CheckedRecord {
    commit: String,
    checks: Vec<String>,
}

impl Entry {
    pub fn as_candidate(&self) -> Candidate {
        Candidate::of(self.commit.clone())
    }

    pub(crate) fn of(taken: Taken, scopes: Option<&Scopes>) -> Result<Entry, Error> {
        let candidate = taken.candidate;
        let corrupt = |column: &'static str, value: String| Error::CorruptCandidate {
            candidate: candidate.id.0,
            column,
            value,
        };
        let checked: CheckedRecord = serde_json::from_value(candidate.checked.clone())
            .map_err(|_| corrupt("checked", candidate.checked.to_string()))?;
        let handed_off = handed_off_checks(&candidate)?;
        let scope = LanderOf::taking(scopes, candidate.scope.as_deref())
            .scope()
            .map(String::from);
        let mut checks = match scopes.zip(scope.as_deref()) {
            None => Vec::new(),
            Some((scopes, scope)) => scopes.landing_checks(scope)?,
        };
        checks.extend(handed_off);
        let steps_from = candidate
            .steps_from
            .ok_or_else(|| corrupt("steps_from", String::from("NULL")))?;
        Ok(Entry {
            unit: taken.unit,
            attempt: candidate.attempt,
            candidate: candidate.id,
            commit: candidate.commit,
            checked: Checked::of(checked.commit, checked.checks),
            checks,
            scope,
            steps_from,
        })
    }
}

fn handed_off_checks(candidate: &tracker::Candidate) -> Result<Vec<Check>, Error> {
    serde_json::from_value(candidate.checks.clone()).map_err(|_| Error::CorruptCandidate {
        candidate: candidate.id.0,
        column: "checks",
        value: candidate.checks.to_string(),
    })
}

pub type Landing = Result<Result<Landed, Refusal>, Stop>;

pub type Lander = fn(&mut Desk<'_, '_>, &[Entry]) -> Vec<Landing>;

pub struct Desk<'s, 'a> {
    setup: &'s mut Setup<'a>,
    lander: &'s LanderOf,
    preview: Option<Previewing>,
}

#[derive(Default)]
struct Previewing {
    fate: Option<Fate>,
}

impl Previewing {
    fn saw(&mut self, fate: Fate) {
        if !self.fate.as_ref().is_some_and(Fate::is_settled) {
            self.fate = Some(fate);
        }
    }
}

impl<'s, 'a> Desk<'s, 'a> {
    pub(crate) fn previewing(setup: &'s mut Setup<'a>, lander: &'s LanderOf) -> Desk<'s, 'a> {
        Desk {
            setup,
            lander,
            preview: Some(Previewing::default()),
        }
    }

    pub(crate) fn into_fate(self) -> Option<Fate> {
        self.preview.and_then(|preview| preview.fate)
    }
}

impl Desk<'_, '_> {
    pub fn land<T>(
        &mut self,
        entry: &Entry,
        work: impl FnOnce(&mut Cx<'_>) -> Result<T, Stop>,
    ) -> Result<T, Stop> {
        let span = tracing::info_span!(
            "landing",
            unit = entry.unit.id.0,
            attempt = entry.attempt,
            candidate = entry.candidate.0,
            scope = entry.scope
        );
        let _entered = span.enter();
        let mut cx = match self.preview {
            None => Cx::landing(self.setup, entry, self.lander),
            Some(_) => Cx::previewing_a_landing(self.setup, entry, self.lander),
        };
        let ended = work(&mut cx);
        if let Some(preview) = &mut self.preview {
            let stopped = ended.as_ref().err();
            preview.saw(fate_reached(&cx, stopped).unwrap_or_else(|| fate_of_end(stopped)));
        }
        match (cx.handed_back.take(), cx.used_up) {
            (Some(back), _) => Err(back.stop()),
            (None, Some(used_up)) => Err(used_up.stop()),
            (None, None) => ended,
        }
    }
}

impl Cx<'_> {
    pub fn workspace_to_land(&mut self) -> Result<Workspace, Stop> {
        let crate::Fence::Candidate(candidate) = self.fence else {
            return Err(Stop::Broken(Error::NoLandingToWorkIn));
        };
        let commit = tracker::load_candidate(self.store.sql()?, candidate)
            .map_err(Error::from)?
            .commit;
        self.landing_workspace(&commit)
    }
}

pub fn serial(desk: &mut Desk<'_, '_>, entries: &[Entry]) -> Vec<Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let workspace = cx.workspace_to_land()?;
                cx.land(&workspace, entry.checked.clone(), &entry.checks)
            })
        })
        .collect()
}

#[derive(Debug)]
pub struct LanderSettled {
    pub unit: UnitId,
    pub attempt: u32,
    pub candidate: CandidateId,
    pub ended: Landing,
    pub unserved: Option<Unserved>,
    pub wrote: Result<Option<Unit>, Error>,
}

impl LanderSettled {
    pub fn recalled_while_settling(&self) -> bool {
        !matches!(self.ended, Ok(Ok(_)) | Err(Stop::Recalled))
            && matches!(&self.wrote, Ok(Some(unit)) if unit.state == machines::unit::State::Parked)
    }

    pub fn outcome_name(&self) -> &'static str {
        if self.recalled_while_settling() {
            return "stopped";
        }
        if self.unserved.is_some() {
            return "put_back";
        }
        match &self.ended {
            Ok(Ok(_)) => "landed",
            Ok(Err(Refusal::BranchBroken { .. })) => "branch_broken",
            Err(Stop::Broken(Error::BringsBack { .. })) => "brings_back",
            Ok(Err(refusal)) if refusal.is_verdict_on_the_work() => "refused",
            Ok(Err(_)) => "put_back",
            Err(Stop::ClaimLost) => "lost",
            Err(Stop::Recalled) => "stopped",
            Err(Stop::SessionsUsedUp(_)) => "sessions_used_up",
            Err(Stop::AllowanceUsedUp(used_up)) => used_up.outcome_name(),
            Err(_) => "put_back",
        }
    }

    pub fn note(&self) -> String {
        let ended = match &self.ended {
            Ok(Ok(landed)) => format!("landed {}", landed.commit()),
            Ok(Err(refusal)) => refusal.describe(),
            Err(stop) => stop.to_string(),
        };
        let ended = match &self.unserved {
            Some(unserved) => format!("{ended}; {}", unserved.while_it_landed()),
            None => ended,
        };
        if self.recalled_while_settling() {
            tracker::recalled_while_settling(&ended)
        } else {
            ended
        }
    }
}

pub fn land_queue(
    setup: &mut Setup<'_>,
    lander: Lander,
    of: &LanderOf,
    mode: Mode,
) -> Result<Vec<LanderSettled>, Error> {
    let of = LanderOf::chosen(setup.scopes.as_ref(), of.scope())?;
    let span = tracing::info_span!("lander", branch = setup.repo.branch, scope = of.scope());
    let _entered = span.enter();
    crate::old_spelling::refuse_work_under_the_old_spelling(setup)?;
    tracker::BranchTurns::new(setup.store)
        .remove_left_by_an_earlier_life(&setup.repo.branch, of.scope())?;
    let takes = of.takes(setup.scopes.as_ref());
    setup.watched.found_nothing = false;
    let mut settled = Vec::new();
    let mut branch = BranchWatch::of(setup, &takes)?;
    loop {
        expire_lapsed(setup)?;
        tidy(setup)?;
        let resumed = Tracker::new(setup.store).landing(&takes)?;
        let (batch, fresh) = if resumed.is_empty() {
            let now = setup.clock.now();
            let pause = usage_pause(setup, now)?;
            record_pause(setup, pause.as_ref());
            let tries = pause.is_some() && tries_the_plan(setup, now)?;
            let pause = pause.filter(|_| !tries);
            let levels = own_levels(setup, now)?;
            let past_the_pause =
                levels.lets_one_start_that_has_its_own() && !paused_at_any_level(setup, now);
            if let Some(pause) = pause.as_ref().filter(|_| !past_the_pause) {
                let wake = pause
                    .until
                    .duration_since(now)
                    .min(USAGE_RECHECK)
                    .max(jiff::SignedDuration::from_secs(1));
                says_it_looked(setup);
                setup.clock.sleep(wake);
                match mode {
                    Mode::Forever { .. } => continue,
                    Mode::Once | Mode::WithoutWaiting | Mode::UntilEmpty => return Ok(settled),
                }
            }
            if let Some(wait) = crate::outage::wait_of_a_lander(setup, now) {
                give_back(setup);
                says_it_looked(setup);
                setup.clock.sleep(wait);
                continue;
            }
            let tip = if Tracker::new(setup.store)
                .broken_bases_waiting(&takes)?
                .is_empty()
            {
                None
            } else {
                tip(setup)
            };
            let now = setup.clock.now();
            let works_on = setup.settings.build.build()?;
            let taken =
                queue_of(setup, &works_on, &levels).take_or_wait(now, tip.as_deref(), &takes)?;
            let taken = match taken {
                Ok(first) => {
                    let size = if stacks::can_stack(setup, &first)? {
                        setup.watched.stacks.take(setup.settings.lands_in_stacks_of)
                    } else {
                        1
                    };
                    let mut batch = vec![first];
                    while batch.len() < size {
                        let next = queue_of(setup, &works_on, &levels)
                            .next_to_take(tip.as_deref(), &takes)?;
                        if !matches!(next, Some(next) if stacks::can_stack(setup, &next)?) {
                            break;
                        }
                        match queue_of(setup, &works_on, &levels).take_or_wait(
                            now,
                            tip.as_deref(),
                            &takes,
                        )? {
                            Ok(next) => batch.push(next),
                            Err(_) => break,
                        }
                    }
                    Ok(batch)
                }
                Err(wait) => Err(wait),
            };
            let passed_over = queue_of(setup, &works_on, &levels)
                .candidates_passed_over_for_level(&takes, tip.as_deref())?;
            passed_over_for_level(setup, &by_name(passed_over));
            match taken {
                Ok(taken) => {
                    record_pause(setup, None);
                    (taken, true)
                }
                Err(wait) => {
                    setup.watched.found_nothing = matches!(wait, tracker::Wait::Empty);
                    give_back(setup);
                    says_it_looked(setup);
                    match mode {
                        Mode::Once | Mode::WithoutWaiting => return Ok(settled),
                        Mode::UntilEmpty if of.is_quiet(setup.store, setup.clock.now())? => {
                            return Ok(settled);
                        }
                        Mode::UntilEmpty => setup.clock.sleep(setup.settings.poll),
                        Mode::Forever { idle } => setup.clock.sleep(idle),
                    }
                    continue;
                }
            }
        } else {
            (resumed, false)
        };
        says_it_looked(setup);
        let (together, alone) = match stacks::arrange(setup, batch)? {
            Arranged::Alone(alone) => (None, alone),
            Arranged::Stacked { together, alone } => (Some(together), alone),
        };
        if let Some(together) = together {
            settled.extend(land_stacked(setup, &of, *together, fresh, &mut branch));
        }
        settled.extend(land_batch(setup, lander, &of, alone, fresh, &mut branch));
        give_back(setup);
        if mode.takes_one() {
            return Ok(settled);
        }
    }
}

fn queue_of<'s>(
    setup: &'s mut Setup<'_>,
    works_on: &os::Build,
    levels: &tracker::HeldByLevel,
) -> Tracker<'s> {
    Tracker::new(setup.store)
        .working_on(Some(works_on.clone()))
        .with_held_by_level(levels)
}

struct BranchWatch {
    broken: Option<String>,
}

impl BranchWatch {
    fn of(setup: &mut Setup<'_>, takes: &LanderTakes) -> Result<BranchWatch, Error> {
        let waiting = Tracker::new(setup.store).broken_bases_waiting(takes)?;
        let broken = if waiting.is_empty() {
            None
        } else {
            tip(setup).filter(|tip| waiting.contains(tip))
        };
        Ok(BranchWatch { broken })
    }

    fn saw(&mut self, settled: &LanderSettled) {
        if settled.wrote.is_err() {
            return;
        }
        match &settled.ended {
            Ok(Err(Refusal::BranchBroken { base, findings })) => {
                if self.broken.as_deref() != Some(base.as_str()) {
                    tracing::warn!(
                        name: "branch.broken",
                        check = findings.check,
                        commit = base,
                        unit = settled.unit.0,
                        "branch.broken"
                    );
                    self.broken = Some(base.clone());
                }
            }
            Ok(Ok(landed)) => {
                if let Some(was) = self.broken.take() {
                    tracing::info!(
                        name: "branch.mended",
                        commit = landed.commit(),
                        was,
                        unit = settled.unit.0,
                        "branch.mended"
                    );
                }
            }
            _ => {}
        }
    }
}

fn tip(setup: &Setup<'_>) -> Option<String> {
    let git = Git::limited_to(setup.settings.git_limit);
    let root = &setup.repo.root;
    if let Err(error) = git.run(root, &["fetch", "-q", &setup.repo.remote]) {
        tracing::warn!(name: "lander.fetch_failed", why = %error, "lander.fetch_failed");
    }
    let tracking = format!("refs/remotes/{}/{}", setup.repo.remote, setup.repo.branch);
    git.run(root, &["rev-parse", "--verify", "--quiet", &tracking])
        .ok()
}

pub fn nothing_to_land(store: &store::Store) -> Result<bool, Error> {
    let waiting: i64 = store.sql()?.query_row(
        "SELECT count(*) FROM unit WHERE state IN ('ready_to_land', 'landing', 'recalling')",
        [],
        |row| row.get(0),
    )?;
    Ok(waiting == 0)
}

pub fn nothing_on_its_way(store: &mut store::Store, now: jiff::Timestamp) -> Result<bool, Error> {
    Ok(Tracker::new(store).on_its_way(now)? == 0)
}

fn stop_what_its_lane_left(setup: &mut Setup<'_>, unit: UnitId, attempt: u32) -> Result<(), Error> {
    crate::start::StopAndWait {
        store: setup.store,
        os: setup.os,
        clock: setup.clock,
        poll: setup.settings.poll,
        stop_timeout: setup.settings.stop_timeout,
        build: &setup.settings.build,
    }
    .every_job_of(unit, attempt)
}

fn land_stacked(
    setup: &mut Setup<'_>,
    of: &LanderOf,
    together: Together,
    fresh: bool,
    branch: &mut BranchWatch,
) -> Vec<LanderSettled> {
    setup.watched.refs = None;
    if fresh {
        for member in &together.stack.members {
            if let Err(error) = stop_what_its_lane_left(setup, member.unit, member.attempt) {
                return together.leaves_its_stack(setup, &error);
            }
        }
    }
    together.land(setup, of, branch)
}

fn land_batch(
    setup: &mut Setup<'_>,
    lander: Lander,
    of: &LanderOf,
    batch: Vec<Taken>,
    fresh: bool,
    branch: &mut BranchWatch,
) -> Vec<LanderSettled> {
    setup.watched.refs = None;
    let mut settled = Vec::new();
    for taken in batch {
        let (unit, attempt, candidate) =
            (taken.unit.id, taken.candidate.attempt, taken.candidate.id);
        if fresh && let Err(error) = stop_what_its_lane_left(setup, unit, attempt) {
            let still_running = Err(error.to_string());
            settled.push(settle_after_stopping(
                setup,
                unit,
                attempt,
                candidate,
                Err(Stop::Broken(error)),
                still_running,
            ));
            continue;
        }
        let entry = match Entry::of(taken, setup.scopes.as_ref()) {
            Ok(entry) => entry,
            Err(error) => {
                settled.push(settle(
                    setup,
                    unit,
                    attempt,
                    candidate,
                    Err(Stop::Broken(error)),
                ));
                continue;
            }
        };
        let began = setup.clock.now();
        let landings = lander(
            &mut Desk {
                setup,
                lander: of,
                preview: None,
            },
            std::slice::from_ref(&entry),
        );
        for landing in landings.into_iter().take(1) {
            if let Err(Stop::Broken(error)) = &landing {
                crate::outage::began_if_unanswered(setup, error, began);
            }
            let ended = settle(
                setup,
                entry.unit.id,
                entry.attempt,
                entry.candidate,
                landing,
            );
            branch.saw(&ended);
            settled.push(ended);
        }
    }
    settled
}

fn settle(
    setup: &mut Setup<'_>,
    unit: UnitId,
    attempt: u32,
    candidate: CandidateId,
    ended: Landing,
) -> LanderSettled {
    let stopped = match &ended {
        Err(Stop::ClaimLost) | Ok(_) => Ok(()),
        Err(_) => crate::start::StopAndWait {
            store: setup.store,
            os: setup.os,
            clock: setup.clock,
            poll: setup.settings.poll,
            stop_timeout: setup.settings.stop_timeout,
            build: &setup.settings.build,
        }
        .every_job_of(unit, attempt)
        .map_err(|error| error.to_string()),
    };
    settle_after_stopping(setup, unit, attempt, candidate, ended, stopped)
}

fn settle_after_stopping(
    setup: &mut Setup<'_>,
    unit: UnitId,
    attempt: u32,
    candidate: CandidateId,
    ended: Landing,
    stopped: Result<(), String>,
) -> LanderSettled {
    let now = setup.clock.now();
    let unserved = match &ended {
        Ok(Ok(_) | Err(Refusal::BranchBroken { .. }))
        | Err(
            Stop::ClaimLost
            | Stop::Recalled
            | Stop::SessionsUsedUp(_)
            | Stop::AllowanceUsedUp(_)
            | Stop::Broken(Error::BringsBack { .. }),
        ) => None,
        _ => setup
            .store
            .sql()
            .ok()
            .and_then(|conn| unserved_in_landing(conn, unit, attempt, candidate)),
    };
    let mut tracker = Tracker::new(setup.store)
        .with_max_refusals(setup.settings.max_refusals)
        .with_max_put_backs(setup.settings.max_put_backs);
    let wrote = match (&ended, &unserved) {
        (Err(stop @ Stop::FromAnotherBuild { .. }), _) => tracker
            .put_back_not_counted_with_cause(unit, candidate, &stop.to_string(), stop.cause(), now)
            .map(Some)
            .map_err(Error::from),
        (Err(stop @ Stop::Broken(error)), _) if error.says_nothing_about_the_work() => tracker
            .put_back_not_counted_with_cause(unit, candidate, &stop.to_string(), stop.cause(), now)
            .map(Some)
            .map_err(Error::from),
        (_, Some(unserved)) => tracker
            .put_back_not_counted_with_cause(
                unit,
                candidate,
                &unserved.while_it_landed(),
                unserved.cause(),
                now,
            )
            .map(Some)
            .map_err(Error::from),
        (ended, None) => match ended {
            Ok(Ok(landed)) => tracker
                .land(unit, candidate, landed.commit(), now)
                .map(Some)
                .map_err(Error::from),
            Ok(Err(refusal @ Refusal::BranchBroken { base, .. })) => tracker
                .put_back_on_broken_base(unit, candidate, base, &refusal.describe(), now)
                .map(Some)
                .map_err(Error::from),
            Ok(Err(refusal @ Refusal::LeftTheStack { why })) => tracker
                .put_back_not_counted_with_cause(unit, candidate, why, refusal.cause(), now)
                .map(Some)
                .map_err(Error::from),
            Ok(Err(refusal)) => {
                serde_json::to_value(refusal)
                    .map_err(Error::from)
                    .and_then(|recorded| {
                        let (note, cause) = (refusal.describe(), refusal.cause());
                        if refusal.is_verdict_on_the_work() {
                            tracker.refuse_with_cause(unit, candidate, &recorded, &note, cause, now)
                        } else {
                            tracker
                                .put_back_with_cause(unit, candidate, &recorded, &note, cause, now)
                        }
                        .map(Some)
                        .map_err(Error::from)
                    })
            }
            Err(Stop::ClaimLost) => Ok(None),
            Err(Stop::Recalled) => tracker
                .stop(unit, candidate, &Stop::Recalled.to_string(), now)
                .map(Some)
                .map_err(Error::from),
            Err(stop) => {
                let why = stop.to_string();
                let brings_back = matches!(stop, Stop::Broken(Error::BringsBack { .. }));
                let refusal = if brings_back {
                    Refusal::BringsBack { why }
                } else {
                    Refusal::Broken { why }
                };
                serde_json::to_value(&refusal)
                    .map_err(Error::from)
                    .and_then(|recorded| {
                        let (note, cause) = (refusal.describe(), stop.cause());
                        let used_up =
                            matches!(stop, Stop::SessionsUsedUp(_) | Stop::AllowanceUsedUp(_));
                        if brings_back || used_up {
                            tracker.escalate_landing(unit, candidate, &recorded, &note, cause, now)
                        } else {
                            tracker
                                .put_back_with_cause(unit, candidate, &recorded, &note, cause, now)
                        }
                        .map(Some)
                        .map_err(Error::from)
                    })
            }
        },
    };
    let settled = LanderSettled {
        unit,
        attempt,
        candidate,
        ended,
        unserved,
        wrote,
    };
    match (&settled.ended, &settled.wrote, &stopped) {
        (Err(Stop::ClaimLost), _, _) => {}
        (_, Ok(_), Err(error)) => tracing::warn!(
            name: "landing.work_tree_kept",
            unit = unit.0,
            path = %landing_tree(&setup.state_dir, unit, attempt).display(),
            why = %error,
            "landing.work_tree_kept"
        ),
        (_, Ok(_), Ok(())) => clear_away(setup, &settled),
        (_, Err(error), _) => tracing::warn!(
            name: "landing.work_tree_kept",
            unit = unit.0,
            path = %landing_tree(&setup.state_dir, unit, attempt).display(),
            why = %format!("the settle was not written, so the candidate may still be landing: {error}"),
            "landing.work_tree_kept"
        ),
    }
    if let Ok(Some(unit)) = &settled.wrote {
        crate::claim_part::tell_if_stuck(setup, unit);
    }
    tracing::info!(
        name: "landing.ended",
        unit = unit.0,
        attempt,
        candidate = candidate.0,
        outcome = settled.outcome_name(),
        note = settled.note(),
        error = settled.wrote.as_ref().err().map(ToString::to_string),
        "landing.ended"
    );
    settled
}

pub(crate) fn unserved_in_landing(
    conn: &rusqlite::Connection,
    unit: UnitId,
    attempt: u32,
    candidate: CandidateId,
) -> Option<Unserved> {
    let read = || -> Result<Vec<(String, String)>, rusqlite::Error> {
        conn.prepare(
            "SELECT effect.kind, effect.result FROM effect JOIN candidate ON candidate.id = ?3
             WHERE effect.unit = ?1 AND effect.attempt = ?2 AND effect.seq >= candidate.steps_from
               AND effect.kind IN ('session', 'review') AND effect.result IS NOT NULL
             ORDER BY effect.seq",
        )?
        .query_map(rusqlite::params![unit.0, attempt, candidate.0], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect()
    };
    let rows = match read() {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(name: "landing.usage_unread", unit = unit.0, why = %error, "landing.usage_unread");
            return None;
        }
    };
    rows.into_iter()
        .find_map(|(kind, result)| unserved_in_step(&kind, &result))
}

fn unserved_in_step(kind: &str, result: &str) -> Option<Unserved> {
    let why = if kind == "review" {
        match serde_json::from_str(result).ok()? {
            Reviewed::NoVerdict { why } => why,
            _ => return None,
        }
    } else {
        match serde_json::from_str(result).ok()? {
            SaidRecord::Lost { how } => how,
            _ => return None,
        }
    };
    Unserved::read_back(&why)
}

fn clear_away(setup: &Setup<'_>, settled: &LanderSettled) {
    let git = Git::limited_to(setup.settings.git_limit);
    let root = &setup.repo.root;
    let path = landing_tree(&setup.state_dir, settled.unit, settled.attempt);
    let base = base_tree(&setup.state_dir, settled.unit, settled.attempt);
    let mut removed = Ok(());
    for tree in [&base, &path] {
        let gone = hold_trees(&setup.state_dir)
            .and_then(|trees| remove_work_tree(&trees, &git, root, tree));
        if let Err(error) = gone {
            tracing::warn!(
                name: "landing.work_tree_kept",
                unit = settled.unit.0,
                path = %tree.display(),
                why = %error,
                "landing.work_tree_kept"
            );
            removed = Err(());
        }
    }
    let landed = matches!(settled.ended, Ok(Ok(_))) && settled.wrote.is_ok();
    if let Ok(Ok(landed)) = &settled.ended
        && settled.wrote.is_ok()
    {
        crate::run::close_fence_pull_request(
            setup,
            settled.unit,
            settled.attempt,
            &format!("landed {}", landed.commit()),
        );
    }
    if landed && removed.is_ok() {
        let pinned = candidate_ref(settled.unit, settled.attempt);
        let mut names = vec![pinned];
        match unit_branch(setup.store, settled.unit) {
            Ok(branch) => names.push(format!("refs/heads/{branch}")),
            Err(error) => tracing::warn!(
                name: "landing.ref_kept",
                unit = settled.unit.0,
                why = %error,
                "landing.ref_kept"
            ),
        }
        for name in names {
            if let Err(error) = delete_ref(&git, root, &name) {
                tracing::warn!(
                    name: "landing.ref_kept",
                    unit = settled.unit.0,
                    git_ref = name,
                    why = %error,
                    "landing.ref_kept"
                );
            }
        }
    }
}

pub(crate) fn delete_ref(git: &Git, root: &std::path::Path, name: &str) -> Result<(), Error> {
    let exists = git
        .ran(root, &["rev-parse", "--verify", "--quiet", name])?
        .code
        == Some(0);
    if exists {
        git.run(root, &["update-ref", "-d", name])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::unserved_in_step;
    use crate::usage::Unserved;

    #[test]
    fn a_review_or_session_not_served_is_read_back_from_its_step_and_others_are_not() {
        for unserved in [
            Unserved::Limit(String::from("You've hit your limit")),
            Unserved::Outage(String::from("API Error: Overloaded")),
            Unserved::ProgramMissing(String::from("claude")),
            Unserved::SignIn(String::from("Failed to authenticate")),
        ] {
            let why = unserved.to_string();
            let review = json!({"reviewed": "no_verdict", "why": why, "job": 4}).to_string();
            let session = json!({"said": "lost", "how": why, "job": 4}).to_string();
            for (kind, result) in [("review", &review), ("session", &session)] {
                let read = unserved_in_step(kind, result);
                assert_eq!(read.as_ref(), Some(&unserved), "{kind}");
            }
            let passed = json!({"reviewed": "pass", "report": why}).to_string();
            assert_eq!(unserved_in_step("review", &passed), None);
        }
        let silent =
            json!({"reviewed": "no_verdict", "why": "the reviewer fell silent"}).to_string();
        assert_eq!(unserved_in_step("review", &silent), None);
    }
}
