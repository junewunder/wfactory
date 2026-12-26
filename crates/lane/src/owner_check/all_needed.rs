use std::collections::{BTreeMap, BTreeSet};

use jiff::SignedDuration;
use jobs::{Job, JobId, load_job};
use machines::Machine;
use machines::job::State;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker};

use super::{
    BY_THEIR_PACKAGES_FILES, HoldsBy, OwnerCheckRun, OwnerChecks, files_of, how_long_it_goes_on,
};
use crate::check::{Judged, RunCheck};
use crate::check_answer::NOT_COUNTED_STARTED_ON;
use crate::check_by_eye::NeededByEye;
use crate::check_wait::Leaves;
use crate::each_package::PackagesUnread;
use crate::early_failure::output_so_far;
use crate::files_copy::FilesCopy;
use crate::finished_check::FinishedCheck;
use crate::needed_checks::{FilesOfRun, NeededCheck, NeededChecks, OnTheseFiles};
use crate::owner::OwnerScope;
use crate::tools::{Budget, CheckRunner, Restart, RunAsk, SESSION_ACTOR, Unanswered};
use crate::tree_asked::tree_mark;
use crate::{Error, Repo};

pub const ALL_NEEDED: &str = "needed";
const PASSES_TIMED: usize = 5;
const STARTED_ON_OTHER_FILES: &str = "the files changed since it started, and the checks they call for are run on them as they stand";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllNeededAsk {
    pub wait: SignedDuration,
    pub go_on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunNotCounted {
    pub check: String,
    pub job: JobId,
    pub started_on: FilesOfRun,
    pub left_to_others: bool,
}

impl RunNotCounted {
    fn in_words(&self) -> String {
        let files = match self.started_on {
            FilesOfRun::AsTheyStand => "these files and was told to stop",
            FilesOfRun::ChangedSince => "other files than these",
            FilesOfRun::Unknown => "files that are not on record",
        };
        format!(
            "job {} of the check {}{NOT_COUNTED_STARTED_ON}{files}: it does not count, and {}.",
            self.job,
            self.check,
            match self.left_to_others {
                true => "goes on for another session that waits for it",
                false => "was stopped if it still ran",
            }
        )
    }

    fn while_it_stops(&self) -> String {
        let why = match self.started_on {
            FilesOfRun::AsTheyStand => "was told to stop",
            FilesOfRun::ChangedSince => "started on other files",
            FilesOfRun::Unknown => "started on files that are not on record",
        };
        format!("job {} of {}, which {why},", self.job, self.check)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeededWait {
    For(OwnerCheckRun),
    ToStop(RunNotCounted),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllNeededRun {
    pub needed: NeededChecks,
    pub ended: Vec<FinishedCheck>,
    pub not_ready: Vec<OwnerCheckRun>,
    pub not_counted: Vec<RunNotCounted>,
    pub waits: Option<NeededWait>,
    pub left: Vec<String>,
}

impl AllNeededRun {
    pub fn all_passed(&self) -> bool {
        self.needed
            .checks
            .iter()
            .all(|needed| matches!(needed.on_these_files, OnTheseFiles::Passed(_)))
    }

    fn some_hold_by_their_packages_files(&self) -> bool {
        self.needed.checks.iter().any(|needed| {
            matches!(&needed.on_these_files, OnTheseFiles::Passed(run) if run.holds_by == HoldsBy::PackageFiles)
        })
    }

    fn stands(&self) -> String {
        let again = format!("call run_check with {ALL_NEEDED}");
        match &self.waits {
            Some(NeededWait::For(OwnerCheckRun::WaitingForRoom { check, .. })) => {
                return format!("{check} waits for room: {again} to try again.");
            }
            Some(NeededWait::For(_)) => {
                return format!(
                    "One is still running: {again} to go on from there; do not poll it with sleep in Bash."
                );
            }
            Some(NeededWait::ToStop(run)) => {
                return format!(
                    "The next starts once {} has stopped: {again} to go on.",
                    run.while_it_stops()
                );
            }
            None => {}
        }
        let failed = self
            .needed
            .checks
            .iter()
            .any(|needed| matches!(needed.on_these_files, OnTheseFiles::Failed(_)));
        let not_passed = failed
            || !self.not_ready.is_empty()
            || self.ended.iter().any(|run| run.judged != Judged::Pass);
        match (not_passed, self.left.is_empty()) {
            (false, true) if self.some_hold_by_their_packages_files() => {
                format!("All of them passed, some only {BY_THEIR_PACKAGES_FILES}.")
            }
            (false, true) => String::from("All of them passed on the files as they stand."),
            (true, true) => String::from("Each has run, and not all of them passed."),
            (true, false) => format!(
                "Not all of them passed, and some are left: {again} once that is fixed, or with go_on to run those left anyway."
            ),
            (false, false) => {
                format!("The files changed while they ran: {again} to check them as they are now.")
            }
        }
    }

    pub fn names_a_fix(&self) -> bool {
        self.ended.iter().any(|run| run.fix.is_some())
            || self
                .without_a_run_that_ended()
                .any(|needed| !needed.fix_after_a_failure().is_empty())
    }

    fn without_a_run_that_ended(&self) -> impl Iterator<Item = &NeededCheck> {
        self.needed
            .checks
            .iter()
            .filter(|needed| self.ended.iter().all(|run| run.check != needed.check))
    }

    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .ended
            .iter()
            .map(FinishedCheck::verdict_in_words)
            .chain(self.not_ready.iter().map(OwnerCheckRun::in_words))
            .collect();
        for needed in self.without_a_run_that_ended() {
            let check = &needed.check;
            match &needed.on_these_files {
                OnTheseFiles::Passed(run) => lines.push(format!(
                    "the check {check} was not run: {}. Its full output is in {}.",
                    run.in_words(),
                    run.output.display()
                )),
                OnTheseFiles::Failed(run) => lines.push(format!(
                    "the check {check} was not run again: it already failed on exactly these files, as job {} at {}. Its full output is in {}. To run it again on them, call run_check with {check}.{}",
                    run.job,
                    run.at,
                    run.output.display(),
                    needed.fix_after_a_failure()
                )),
                _ => {}
            }
        }
        lines.extend(self.not_counted.iter().map(RunNotCounted::in_words));
        match &self.waits {
            Some(NeededWait::For(OwnerCheckRun::Running {
                check,
                job,
                since,
                ran,
                time_limit,
                output,
                goes,
                shared,
                ..
            })) => lines.push(format!(
                "the check {check} is still running: {}. Full output for job {job} is in {}. {}",
                how_long_it_goes_on(*since, *ran, *time_limit, shared.as_deref()),
                output.display(),
                goes.in_words()
            )),
            Some(NeededWait::For(OwnerCheckRun::WaitingForRoom { check, no_room, .. })) => {
                lines.push(format!("the check {check} has not started: {no_room}."));
            }
            _ => {}
        }
        if !self.left.is_empty() {
            lines.push(format!("left, in this order: {}.", self.left.join(", ")));
        }
        lines
    }

    pub fn in_words(&self) -> String {
        let mut told = vec![match self.needed.checks.len() {
            0 => self.needed.in_words(),
            called_for => format!(
                "Checks this change calls for: {called_for}. {}",
                self.stands()
            ),
        }];
        told.extend(self.lines().into_iter().map(|line| format!("- {line}")));
        if !self.needed.checks.is_empty() && !self.needed.by_eye.is_empty() {
            told.push(String::from("These no command can judge, so none was run:"));
            told.extend(self.needed.by_eye.iter().map(NeededByEye::in_words));
        }
        if !self.needed.checks.is_empty() {
            let unread = self.needed.packages_unread.iter();
            told.extend(unread.map(PackagesUnread::in_words));
        }
        let uncovered = &self.needed.covered_by_no_check;
        if !self.needed.checks.is_empty() && !uncovered.is_empty() {
            told.push(format!("No check covers: {}.", uncovered.join(", ")));
        }
        for run in self.ended.iter().filter(|run| run.judged != Judged::Pass) {
            told.push(format!(
                "\nFrom the output of {}:\n{}",
                run.check,
                run.output_in_words()
            ));
        }
        if let Some(NeededWait::For(
            run @ OwnerCheckRun::Running {
                check, output_tail, ..
            },
        )) = &self.waits
            && let Some(failed) = run.failed_so_far()
        {
            told.push(format!(
                "\nFrom the output of {check}: {}",
                output_so_far(Some(failed), output_tail)
            ));
        }
        told.join("\n")
    }
}

enum InTheWay {
    Nothing,
    Cleared,
    RunsOnTheseFiles(String),
    Stopping(RunNotCounted),
}

type Took = BTreeMap<String, Option<SignedDuration>>;

impl OwnerScope {
    pub fn run_all_needed(
        &self,
        runner: &mut CheckRunner<'_>,
        repo: &Repo,
        ask: AllNeededAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<AllNeededRun, Error> {
        let span = tracing::info_span!("owner_needed_checks", owner_session = self.server);
        let _entered = span.enter();
        let budget = Budget::start(runner.clock, ask.wait);
        let mut took = Took::new();
        let mut ended: Vec<FinishedCheck> = Vec::new();
        let mut not_ready: Vec<OwnerCheckRun> = Vec::new();
        let mut not_counted = Vec::new();
        let mut tried = BTreeSet::new();
        loop {
            let now = runner.clock.now();
            let (needed, files) =
                self.needed_on_files(runner.store, runner.os, now, repo, checks)?;
            for needed in &needed.checks {
                if !took.contains_key(&needed.check) {
                    let time = usual_time_of_a_pass(runner.store, &needed.asks_for.run)?;
                    took.insert(needed.check.clone(), time);
                }
            }
            let mut left = self.left_the_quickest_first(&needed, &took);
            let going = match self.clear_the_way(
                runner,
                &files,
                budget,
                (&mut *checks, &mut *unanswered),
                &mut not_counted,
            )? {
                InTheWay::Cleared => continue,
                InTheWay::Nothing => None,
                InTheWay::RunsOnTheseFiles(check) => Some(check),
                InTheWay::Stopping(run) => {
                    return Ok(AllNeededRun {
                        needed,
                        ended,
                        not_ready,
                        not_counted,
                        waits: Some(NeededWait::ToStop(run)),
                        left,
                    });
                }
            };
            let one_did_not_pass = !not_ready.is_empty()
                || ended.iter().any(|run| run.judged != Judged::Pass)
                || needed
                    .checks
                    .iter()
                    .any(|needed| matches!(needed.on_these_files, OnTheseFiles::Failed(_)));
            let next = going.or_else(|| {
                left.iter()
                    .find(|check| !tried.contains(*check))
                    .filter(|_| ask.go_on || !one_did_not_pass)
                    .cloned()
            });
            let Some(next) = next else {
                return Ok(AllNeededRun {
                    needed,
                    ended,
                    not_ready,
                    not_counted,
                    waits: None,
                    left,
                });
            };
            let one = RunAsk {
                check: next.clone(),
                wait: budget.left(runner.clock),
                restart: Restart::Never,
            };
            let ran = match needed.checks.iter().find(|needed| needed.check == next) {
                Some(needed) => self.run_offered(
                    runner,
                    (needed.offered, &needed.asks_for),
                    (&one, None),
                    (&mut *checks, &mut *unanswered),
                    &|_| {},
                )?,
                None => self.run_check(runner, &one, checks, unanswered)?,
            };
            match ran.run {
                OwnerCheckRun::Ended(finished) => ended.push(finished),
                OwnerCheckRun::AlreadyPassed { .. } => {}
                did_not_run
                @ (OwnerCheckRun::NotReady { .. } | OwnerCheckRun::NotCopied { .. }) => {
                    not_ready.push(did_not_run);
                }
                waits @ (OwnerCheckRun::Running { .. } | OwnerCheckRun::WaitingForRoom { .. }) => {
                    left.retain(|check| *check != next);
                    return Ok(AllNeededRun {
                        needed,
                        ended,
                        not_ready,
                        not_counted,
                        waits: Some(NeededWait::For(waits)),
                        left,
                    });
                }
            }
            tried.insert(next);
        }
    }

    fn left_the_quickest_first(&self, needed: &NeededChecks, took: &Took) -> Vec<String> {
        let mut left: Vec<_> = needed
            .checks
            .iter()
            .filter(|needed| {
                !matches!(
                    needed.on_these_files,
                    OnTheseFiles::Passed(_) | OnTheseFiles::Failed(_)
                )
            })
            .collect();
        left.sort_by_key(|needed| {
            let to_hear = matches!(needed.on_these_files, OnTheseFiles::NotHeardYet { .. });
            let took = took.get(&needed.check).copied().flatten();
            (!to_hear, took.is_none(), took)
        });
        left.into_iter()
            .map(|needed| needed.check.clone())
            .collect()
    }

    pub(super) fn check_run_as(&self, job: &Job) -> Option<RunCheck> {
        let tag = job.tag.as_deref().and_then(crate::OwnerJobTag::parse)?;
        self.is_of_this_tree(&tag, job).then_some(())?;
        let (offered, _) = self.offer_of(&tag, job)?;
        let index = offered.checked_sub(self.offer_of_check(0))?;
        self.may_run
            .get(index)
            .map(|check| check.run_started_as(&job.spec.command))
            .filter(|check| check.command == job.spec.command)
    }

    fn clear_the_way(
        &self,
        runner: &mut CheckRunner<'_>,
        files: &str,
        budget: Budget,
        (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
        not_counted: &mut Vec<RunNotCounted>,
    ) -> Result<InTheWay, Error> {
        let here = tree_mark(&self.checkout);
        let mut going = None;
        let mut cleared = false;
        for (_, job) in self.started(runner.store.sql()?)? {
            let Some(check) = self.check_run_as(&job) else {
                continue;
            };
            let to_hear = checks.is_to_hear(job.id, &here);
            if job.state.is_final() && !to_hear {
                continue;
            }
            let now = runner.clock.now();
            let job = runner.jobs().observe(job.id, now)?;
            runner.jobs().refuse_one_under_another_runner(&job)?;
            let mut run = RunNotCounted {
                check: check.name.clone(),
                job: job.id,
                started_on: files_of(runner.store, job.id, files)?,
                left_to_others: false,
            };
            let live = OwnerScope::live(&job);
            let given_up = job.state == State::Stopping && !to_hear;
            let on_a_copy = FilesCopy::of_the_check_run_as(&job).is_some();
            if (on_a_copy || run.started_on == FilesOfRun::AsTheyStand) && !given_up {
                if !job.state.is_final() {
                    going = Some(run.check);
                }
                continue;
            }
            let now = runner.clock.now();
            let leaves = (Leaves::ThisCheckout, STARTED_ON_OTHER_FILES);
            run.left_to_others =
                self.leaves_it_to_others(runner.store, job.id, leaves, now)? && live;
            if live && !run.left_to_others {
                runner
                    .jobs()
                    .stop(job.id, SESSION_ACTOR, STARTED_ON_OTHER_FILES, now)?;
            }
            if to_hear || live {
                not_counted.push(run.clone());
            }
            checks.hears_no_more_of(job.id, &here);
            unanswered.times_no_more(job.id);
            cleared = true;
            if !run.left_to_others && !has_stopped(runner, job.id, budget)? {
                return Ok(InTheWay::Stopping(run));
            }
        }
        Ok(match going {
            _ if cleared => InTheWay::Cleared,
            Some(check) => InTheWay::RunsOnTheseFiles(check),
            None => InTheWay::Nothing,
        })
    }
}

pub(super) fn has_stopped(
    runner: &mut CheckRunner<'_>,
    job: JobId,
    budget: Budget,
) -> Result<bool, Error> {
    loop {
        let now = runner.clock.now();
        let seen = runner.jobs().observe(job, now)?;
        if seen.state.is_final() {
            return Ok(true);
        }
        runner.jobs().refuse_one_under_another_runner(&seen)?;
        let left = budget.left(runner.clock);
        if left.is_zero() {
            return Ok(false);
        }
        runner.clock.sleep(runner.poll.min(left));
    }
}

fn usual_time_of_a_pass(
    store: &mut Store,
    check: &RunCheck,
) -> Result<Option<SignedDuration>, Error> {
    let mut passes: BTreeSet<JobId> = store
        .sql()?
        .prepare(
            "SELECT job FROM owner_check_run
             WHERE check_name = ?1 AND command = ?2 AND verdict = 'pass'
             UNION
             SELECT job FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2 AND passed_on IS NOT NULL",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?],
            |row| row.get(0).map(JobId),
        )?
        .collect::<Result<_, _>>()?;
    passes.extend(
        Tracker::new(store)
            .runs_on_trees(&check.name, &check.command)?
            .into_iter()
            .filter(|run| run.verdict == Some(CheckVerdict::Pass))
            .filter_map(|run| run.job.map(JobId)),
    );
    let mut times = Vec::new();
    for id in passes.into_iter().rev().take(PASSES_TIMED) {
        let job = load_job(store.sql()?, id)?;
        times.extend(job.ran());
    }
    times.sort_unstable();
    Ok(times.get(times.len() / 2).copied())
}
