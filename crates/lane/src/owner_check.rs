mod all_needed;
mod began_here;
mod earlier_files;
pub(crate) mod target;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, NoRoom, load_job};
use os::Os;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::UnitId;

use crate::Error;
use crate::already_passed::{
    EarlierPass, OnFiles, Verdict, VerdictsOnFiles, failed_elsewhere_on_package_files,
};
use crate::check::{Judged, RunCheck, limit_ms, memory_cap};
use crate::check_answer::check_and_target;
use crate::check_fix::CheckFix;
use crate::check_wait::{Leaves, SharedRun, hold_starts};
use crate::command::Run;
use crate::each_package::{OnePackage, PackageFiles, package_files_in};
use crate::early_failure::{AnswersAt, output_so_far};
use crate::files_copy::FilesCopy;
use crate::files_here::{a_commit_can_hold, files_as_they_stand, files_here, git_tree_of};
use crate::finished_check::{FinishedCheck, Reuse};
use crate::how_it_goes::HowItGoes;
use crate::needed_checks::{FilesOfRun, OnTheseFiles, OperatorCheck};
use crate::owner::{EarlierRuns, OwnerJobTag, OwnerScope};
use crate::ready_first::{NotReady, Readiness};
use crate::session_jobs::{JobNow, follow_job};
use crate::tests_ran::MustRunTests;
use crate::tools::{
    Budget, CheckRunner, RESTARTED, Restart, RunAsk, Unanswered, unless_begun_meanwhile,
};
use crate::tree_asked::tree_mark;
use crate::unsteady::unsteady_among;
use earlier_files::FILES_CHANGED;
use target::{NotYetListed, ONLY_THE_TARGET, ToRun};

pub use all_needed::{ALL_NEEDED, AllNeededAsk, AllNeededRun, NeededWait, RunNotCounted};
pub use began_here::{BeganHere, RunsHere};
pub use earlier_files::{Became, ChangedFiles, OwnerCheckAnswer, RunOnEarlierFiles};
pub use target::CheckTarget;

pub(crate) const BY_THEIR_PACKAGES_FILES: &str = "by the files of their packages, the packages those depend on and the files outside every package";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldsBy {
    ExactFiles,
    PackageFiles,
}

impl HoldsBy {
    pub(crate) fn which_files(self) -> &'static str {
        match self {
            HoldsBy::ExactFiles => "these files",
            HoldsBy::PackageFiles => {
                "these files of its package, the packages it depends on and outside every package, while others differ"
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AskedFiles<'a> {
    pub(crate) all: OnFiles<'a>,
    pub(crate) of_package: Option<PackageFiles<'a>>,
}

impl<'a> AskedFiles<'a> {
    pub(crate) fn here(all: &'a str, of_package: Option<PackageFiles<'a>>) -> AskedFiles<'a> {
        AskedFiles {
            all: OnFiles::Here(all),
            of_package,
        }
    }

    fn each(self) -> impl Iterator<Item = (HoldsBy, OnFiles<'a>)> {
        let of_package = self
            .of_package
            .map(|package| (HoldsBy::PackageFiles, package.files));
        std::iter::once((HoldsBy::ExactFiles, self.all)).chain(of_package)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EarlierRun {
    pub unit: Option<UnitId>,
    pub job: JobId,
    pub at: Timestamp,
    pub output: PathBuf,
    pub holds_by: HoldsBy,
}

impl EarlierRun {
    pub fn in_words(&self) -> String {
        match self.holds_by {
            HoldsBy::ExactFiles => self.as_a_pass().in_words(),
            HoldsBy::PackageFiles => format!(
                "it already passed on {}, at {}, as job {}. That it still holds goes by the package's files alone, so no gate takes this pass",
                self.holds_by.which_files(),
                self.at,
                self.job
            ),
        }
    }

    fn as_a_pass(&self) -> EarlierPass {
        EarlierPass {
            unit: self.unit,
            job: Some(self.job),
            at: self.at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CheckedFiles {
    command: Vec<String>,
    tree: String,
}

impl CheckedFiles {
    fn of(check: &RunCheck, tree: &str) -> CheckedFiles {
        CheckedFiles {
            command: check.command.clone(),
            tree: tree.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OfferedIn {
    offered: usize,
    command: Vec<String>,
    tree: String,
}

#[derive(Debug, Clone, Default)]
pub struct OwnerChecks(Arc<Mutex<Heard>>);

#[derive(Debug, Default)]
struct Heard {
    unreported: BTreeSet<(JobId, OfferedIn)>,
    set_aside: BTreeMap<CheckedFiles, BTreeSet<JobId>>,
}

fn latest_on_package_files(
    store: &mut Store,
    check: &RunCheck,
    package: PackageFiles<'_>,
) -> Result<Option<Verdict>, Error> {
    let latest =
        VerdictsOnFiles::of_package_files_and_for_no_gate(store, check, package.files)?.latest();
    Ok(match latest {
        Some(pass)
            if pass.passed
                && failed_elsewhere_on_package_files(store, check, package, pass.run.at)? =>
        {
            None
        }
        latest => latest,
    })
}

fn failed_since(
    store: &mut Store,
    check: &RunCheck,
    files: AskedFiles<'_>,
    since: Timestamp,
) -> Result<bool, Error> {
    let is_a_later_failure = |latest: &Verdict| !latest.passed && latest.run.at >= since;
    let on_all = VerdictsOnFiles::of(store, check, files.all)?.latest();
    if on_all.as_ref().is_some_and(is_a_later_failure) {
        return Ok(true);
    }
    let Some(package) = files.of_package else {
        return Ok(false);
    };
    let latest =
        VerdictsOnFiles::of_package_files_and_for_no_gate(store, check, package.files)?.latest();
    if latest.as_ref().is_some_and(is_a_later_failure) {
        return Ok(true);
    }
    let since = latest.map_or(since, |latest| since.max(latest.run.at));
    failed_elsewhere_on_package_files(store, check, package, since)
}

fn on_record(
    store: &mut Store,
    check: &RunCheck,
    files: AskedFiles<'_>,
    holds_by: HoldsBy,
) -> Result<OnTheseFiles, Error> {
    let latest = match (holds_by, files.of_package) {
        (HoldsBy::ExactFiles, _) => VerdictsOnFiles::of(store, check, files.all)?.latest(),
        (HoldsBy::PackageFiles, Some(package)) => latest_on_package_files(store, check, package)?,
        (HoldsBy::PackageFiles, None) => None,
    };
    let Some(latest) = latest else {
        return Ok(OnTheseFiles::NeverRan);
    };
    let Some(job) = latest.run.job else {
        return Ok(OnTheseFiles::NeverRan);
    };
    let run = EarlierRun {
        unit: latest.run.unit,
        job,
        at: latest.run.at,
        output: load_job(store.sql()?, job)?.spec.output,
        holds_by,
    };
    Ok(if latest.passed {
        OnTheseFiles::Passed(run)
    } else {
        OnTheseFiles::Failed(run)
    })
}

impl OwnerChecks {
    pub fn new() -> OwnerChecks {
        OwnerChecks::default()
    }

    fn lock(&self) -> MutexGuard<'_, Heard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_to_be_heard(&self, job: JobId, of: OfferedIn) {
        self.lock().unreported.insert((job, of));
    }

    pub fn has_one_not_heard_to_its_end(&self) -> bool {
        !self.lock().unreported.is_empty()
    }

    pub(crate) fn verdict_on(
        &self,
        store: &mut Store,
        check: &RunCheck,
        files: AskedFiles<'_>,
    ) -> Result<OnTheseFiles, Error> {
        let on_all = match on_record(store, check, files, HoldsBy::ExactFiles)? {
            OnTheseFiles::Passed(run) if self.is_set_aside(check, files, &run) => {
                OnTheseFiles::PassSetAside(run)
            }
            recorded => recorded,
        };
        if matches!(
            on_all,
            OnTheseFiles::NeverRan | OnTheseFiles::PassSetAside(_)
        ) && let OnTheseFiles::Passed(run) =
            on_record(store, check, files, HoldsBy::PackageFiles)?
        {
            if !self.is_set_aside(check, files, &run) {
                return Ok(OnTheseFiles::Passed(run));
            }
            if on_all == OnTheseFiles::NeverRan {
                return Ok(OnTheseFiles::PassSetAside(run));
            }
        }
        Ok(on_all)
    }

    fn is_set_aside(&self, check: &RunCheck, files: AskedFiles<'_>, run: &EarlierRun) -> bool {
        files
            .each()
            .filter(|(holds_by, _)| *holds_by == run.holds_by)
            .any(|(_, files)| self.given_up_on(check, files.as_kept()).contains(&run.job))
    }

    fn passes_for(
        &self,
        store: &mut Store,
        to_run: &ToRun,
        files: AskedFiles<'_>,
    ) -> Result<Vec<PassFor>, Error> {
        let own = self.verdict_on(store, &to_run.check, files)?;
        let mut passes = Vec::new();
        if to_run.check.must_run_tests != MustRunTests::Always
            && let Some(part) = &to_run.part
            && let OnTheseFiles::Passed(run) = self.verdict_on(store, &part.whole, files)?
            && !self.is_set_aside(&to_run.check, files, &run)
            && !failed_since(store, &to_run.check, files, run.at)?
        {
            passes.push(PassFor {
                run,
                by_the_whole: true,
            });
        }
        if let OnTheseFiles::Passed(run) = own {
            passes.push(PassFor {
                run,
                by_the_whole: false,
            });
        }
        Ok(passes)
    }

    fn set_passes_aside(
        &self,
        store: &mut Store,
        to_run: &ToRun,
        files: AskedFiles<'_>,
    ) -> Result<(), Error> {
        let whole = to_run.part.as_ref().map(|part| &part.whole);
        for check in std::iter::once(&to_run.check).chain(whole) {
            for (holds_by, asked) in files.each() {
                if let OnTheseFiles::Passed(run) = on_record(store, check, files, holds_by)? {
                    self.lock()
                        .set_aside
                        .entry(CheckedFiles::of(&to_run.check, asked.as_kept()))
                        .or_default()
                        .insert(run.job);
                }
            }
        }
        Ok(())
    }

    fn unreported_run_of(&self, asked: &OfferedIn) -> Option<JobId> {
        self.lock()
            .unreported
            .iter()
            .find(|(_, of)| of == asked)
            .map(|(job, _)| *job)
    }

    fn is_to_hear(&self, job: JobId, tree: &str) -> bool {
        self.lock()
            .unreported
            .iter()
            .any(|(to_hear, of)| *to_hear == job && of.tree == tree)
    }

    pub(crate) fn forget(&self, job: JobId) {
        self.lock()
            .unreported
            .retain(|(to_hear, _)| *to_hear != job);
    }

    fn hears_no_more_of(&self, job: JobId, tree: &str) {
        self.lock()
            .unreported
            .retain(|(to_hear, of)| *to_hear != job || of.tree != tree);
    }

    fn given_up_on(&self, check: &RunCheck, tree: &str) -> BTreeSet<JobId> {
        self.lock()
            .set_aside
            .get(&CheckedFiles::of(check, tree))
            .cloned()
            .unwrap_or_default()
    }

    fn gives_up_on(&self, check: &RunCheck, tree: &str, job: JobId) {
        self.lock()
            .set_aside
            .entry(CheckedFiles::of(check, tree))
            .or_default()
            .insert(job);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RunToHear<'a> {
    pub job: &'a Job,
    pub shared: Option<&'a SharedRun>,
}

struct PassFor {
    run: EarlierRun,
    by_the_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerCheckRun {
    AlreadyPassed {
        check: String,
        target: Option<String>,
        by_the_whole: bool,
        earlier: EarlierRun,
    },
    Ended(FinishedCheck),
    Running {
        check: String,
        target: Option<String>,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
        failed_so_far: Option<String>,
        output_tail: String,
        goes: Box<HowItGoes>,
        shared: Option<Box<SharedRun>>,
        on_a_copy: bool,
    },
    WaitingForRoom {
        check: String,
        target: Option<String>,
        no_room: Box<NoRoom>,
    },
    NotReady {
        check: String,
        target: Option<String>,
        not_ready: NotReady,
    },
    DidNotRun {
        check: String,
        target: Option<String>,
        why: String,
    },
}

fn the_same(target: Option<&str>) -> &'static str {
    match target {
        Some(_) => "the same check and target",
        None => "the same check",
    }
}

fn how_long_it_goes_on(
    since: Timestamp,
    ran: SignedDuration,
    time_limit: SignedDuration,
    shared: Option<&SharedRun>,
) -> String {
    let ran = whole_seconds(ran);
    match shared {
        Some(shared) => format!(
            "{} started it at {since}, {ran:#} ago, and it is stopped at its limit of {time_limit:#}, or once no session waits for it",
            shared.whose()
        ),
        None => format!(
            "it started at {since}, {ran:#} ago, and is stopped at its limit of {time_limit:#}, or when this session ends"
        ),
    }
}

fn whole_seconds(duration: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(duration.as_secs())
}

impl OwnerCheckRun {
    pub fn in_words(&self) -> String {
        match self {
            OwnerCheckRun::AlreadyPassed {
                check,
                target,
                by_the_whole,
                earlier,
            } => {
                let ran = match (target, by_the_whole) {
                    (None, _) => String::new(),
                    (Some(_), true) => String::from(" That run was of the whole check."),
                    (Some(_), false) => format!(" {ONLY_THE_TARGET}"),
                };
                format!(
                    "the check {} was not run: {}.{ran} Its full output is in {}. To run it on these files anyway, call run_check with restart.",
                    check_and_target(check, target.as_deref()),
                    earlier.in_words(),
                    earlier.output.display()
                )
            }
            OwnerCheckRun::Ended(finished) => finished.in_words(),
            OwnerCheckRun::Running {
                check,
                target,
                job,
                since,
                ran,
                time_limit,
                output,
                failed_so_far,
                output_tail,
                goes,
                shared,
                on_a_copy,
            } => format!(
                "the check {} is still running: {}. Call run_check with {} to keep waiting for this run{}; do not poll it with sleep in Bash. Full output for job {job} is in {}. {} {}",
                check_and_target(check, target.as_deref()),
                how_long_it_goes_on(*since, *ran, *time_limit, shared.as_deref()),
                the_same(target.as_deref()),
                match on_a_copy {
                    true => {
                        ", which runs on a copy of the files, so that no edit here changes its verdict"
                    }
                    false => {
                        ", or, once files have changed, to run the check on them in its place"
                    }
                },
                output.display(),
                goes.in_words(),
                output_so_far(failed_so_far.as_deref(), output_tail)
            ),
            OwnerCheckRun::WaitingForRoom {
                check,
                target,
                no_room,
            } => format!(
                "the check {} has not started: {no_room}. Call run_check with {} to try again.",
                check_and_target(check, target.as_deref()),
                the_same(target.as_deref())
            ),
            OwnerCheckRun::NotReady {
                check,
                target,
                not_ready,
            } => format!(
                "the check {} gave no verdict and did not run: {}",
                check_and_target(check, target.as_deref()),
                not_ready.in_words()
            ),
            OwnerCheckRun::DidNotRun { check, target, why } => format!(
                "the check {} gave no verdict and did not run: {why}.",
                check_and_target(check, target.as_deref())
            ),
        }
    }

    pub fn verdict(&self) -> &'static str {
        match self {
            OwnerCheckRun::AlreadyPassed { .. } => "already_passed",
            OwnerCheckRun::Ended(finished) => finished.judged.name(),
            OwnerCheckRun::Running { .. } => "running",
            OwnerCheckRun::WaitingForRoom { .. } => "waiting_for_room",
            OwnerCheckRun::NotReady { .. } | OwnerCheckRun::DidNotRun { .. } => "no_verdict",
        }
    }

    pub fn failed_so_far(&self) -> Option<&str> {
        match self {
            OwnerCheckRun::Running { failed_so_far, .. } => failed_so_far.as_deref(),
            _ => None,
        }
    }

    pub fn job(&self) -> Option<JobId> {
        match self {
            OwnerCheckRun::AlreadyPassed { earlier, .. } => Some(earlier.job),
            OwnerCheckRun::Ended(finished) => Some(finished.job),
            OwnerCheckRun::Running { job, .. } => Some(*job),
            OwnerCheckRun::WaitingForRoom { .. }
            | OwnerCheckRun::NotReady { .. }
            | OwnerCheckRun::DidNotRun { .. } => None,
        }
    }
}

pub(crate) struct RunsSoFar {
    earlier: EarlierRuns,
    unreported: Option<JobId>,
}

impl RunsSoFar {
    pub(crate) fn to_hear(&self) -> Option<JobId> {
        self.unreported.or(self.earlier.live)
    }
}

struct Asked<'a> {
    to_run: ToRun,
    not_yet_listed: NotYetListed<'a>,
    pass_holds_for: Option<&'a OnePackage>,
    fix: Option<&'a CheckFix>,
    readiness: Option<&'a Readiness>,
    copied_as: Option<&'a str>,
    offered: usize,
    budget: Budget,
    started: &'a dyn Fn(RunToHear<'_>),
}

impl OwnerScope {
    pub fn check_names(&self) -> Vec<String> {
        self.may_run
            .iter()
            .map(OperatorCheck::name_to_ask_for)
            .collect()
    }

    pub fn may_be_asked_for(&self, name: &str) -> bool {
        self.may_run.iter().any(|check| check.is_asked_for_by(name))
    }

    pub(crate) fn check_asked_for(&self, name: &str) -> Result<(usize, OperatorCheck), Error> {
        let whole =
            |check: &OperatorCheck| !check.runs_for_each_package() && check.run.name == name;
        if let Some((index, check)) = self.may_run.iter().enumerate().find(|(_, one)| whole(one)) {
            return Ok((index, check.clone()));
        }
        let mut found = Vec::new();
        for (index, check) in self.may_run.iter().enumerate() {
            if !check.runs_for_each_package() || !check.is_asked_for_by(name) {
                continue;
            }
            let files = files_as_they_stand(&self.checkout, &self.server)?;
            for on_it in check.runs_in(&self.checkout, git_tree_of(&files))? {
                if on_it.run.name == name {
                    return Ok((index, on_it));
                }
                found.push(on_it.run.name);
            }
        }
        if !found.is_empty() {
            return Err(Error::NoSuchPackage {
                name: name.to_owned(),
                names: found.join(", "),
            });
        }
        Err(Error::NotMayRun {
            name: name.to_owned(),
            names: self.check_names().join(", "),
        })
    }

    pub(crate) fn run_asked_for(
        &self,
        name: &str,
        target: Option<&str>,
    ) -> Result<RunCheck, Error> {
        let (_, check) = self.check_asked_for(name)?;
        Ok(ToRun::of(&check, target, &self.checkout)?.check)
    }

    pub fn run_check(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckAnswer, Error> {
        self.run_check_telling(runner, ask, checks, unanswered, &|_| {})
    }

    pub fn run_check_on(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        target: Option<&str>,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckAnswer, Error> {
        self.run_part_telling(runner, (ask, target), checks, unanswered, &|_| {})
    }

    pub fn run_check_telling(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckAnswer, Error> {
        self.run_part_telling(runner, (ask, None), checks, unanswered, started)
    }

    fn run_part_telling(
        &self,
        runner: &mut CheckRunner<'_>,
        (ask, target): (&RunAsk, Option<&str>),
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckAnswer, Error> {
        let (index, check) = self.check_asked_for(&ask.check)?;
        self.run_offered(
            runner,
            (index, &check),
            (ask, target),
            (checks, unanswered),
            started,
        )
    }

    pub(crate) fn run_offered(
        &self,
        runner: &mut CheckRunner<'_>,
        (index, check): (usize, &OperatorCheck),
        (ask, target): (&RunAsk, Option<&str>),
        (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckAnswer, Error> {
        let span = tracing::info_span!(
            "owner_check",
            owner_session = self.server,
            check = check.run.name,
            target
        );
        let _entered = span.enter();
        let answered = ToRun::of(check, target, &self.checkout).and_then(|to_run| {
            let asked = Asked {
                to_run,
                not_yet_listed: NotYetListed::of(check),
                pass_holds_for: check.pass_holds_for(),
                fix: check.fix(),
                readiness: check.readiness(),
                copied_as: self
                    .may_run
                    .get(index)
                    .filter(|_| check.runs_on_a_copy())
                    .map(|declared| declared.run.name.as_str()),
                offered: self.offer_of_check(index),
                budget: Budget::start(runner.clock, ask.wait),
                started,
            };
            unless_begun_meanwhile(|| {
                self.answer_check(runner, &asked, ask.restart, checks, unanswered)
            })
        });
        let answer = match answered {
            Err(Error::CheckTargetsUnread { name, why }) => OwnerCheckAnswer {
                run: OwnerCheckRun::DidNotRun {
                    check: name,
                    target: target.map(String::from),
                    why,
                },
                on_earlier_files: None,
            },
            answered => answered?,
        };
        tracing::info!(
            name: "check.tried_by_owner_session",
            owner_session = self.server,
            check = check.run.name,
            target,
            job = answer.run.job().map(|job| job.0),
            verdict = answer.run.verdict(),
            "check.tried_by_owner_session"
        );
        Ok(answer)
    }

    pub(crate) fn runs_so_far(
        &self,
        within: (&mut Store, &dyn Os),
        now: Timestamp,
        offered: usize,
        check: &RunCheck,
        checks: &OwnerChecks,
    ) -> Result<RunsSoFar, Error> {
        Ok(RunsSoFar {
            earlier: self.earlier_runs(within, now, offered, &Run::from(check))?,
            unreported: checks.unreported_run_of(&self.offered_here(offered, check)),
        })
    }

    fn offered_here(&self, offered: usize, check: &RunCheck) -> OfferedIn {
        OfferedIn {
            offered,
            command: check.command.clone(),
            tree: tree_mark(&self.checkout),
        }
    }

    fn answer_check(
        &self,
        runner: &mut CheckRunner<'_>,
        asked: &Asked<'_>,
        restart: Restart,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckAnswer, Error> {
        let check = &asked.to_run.check;
        let now = runner.clock.now();
        let so_far =
            self.runs_so_far((runner.store, runner.os), now, asked.offered, check, checks)?;
        let mut on_earlier_files = None;
        if restart == Restart::Always {
            self.lists_the_target(asked, so_far.to_hear())?;
            if let Some(job) = so_far.earlier.live {
                self.lets_go_of(runner, job, RESTARTED)?;
            }
            for job in [so_far.earlier.live, so_far.unreported]
                .into_iter()
                .flatten()
            {
                let ran_on = RanOn::kept(runner.store, job)?;
                for files in [ran_on.started_on, ran_on.package_files]
                    .into_iter()
                    .flatten()
                {
                    checks.gives_up_on(check, &files, job);
                }
                checks.hears_no_more_of(job, &tree_mark(&self.checkout));
                unanswered.times_no_more(job);
            }
        } else if let Some(job) = so_far.to_hear() {
            let outdated = match restart {
                Restart::WhenFilesChanged
                    if so_far.earlier.live == Some(job) && !runs_on_a_copy(runner.store, job)? =>
                {
                    self.on_earlier_files(runner, job)?
                }
                _ => None,
            };
            let Some(outdated) = outdated else {
                let run = self.follow_check(runner, asked, job, checks, unanswered)?;
                let on_earlier_files = match run {
                    OwnerCheckRun::Running { .. } => self.on_earlier_files(runner, job)?,
                    _ => None,
                };
                return Ok(OwnerCheckAnswer {
                    run,
                    on_earlier_files,
                });
            };
            self.lists_the_target(asked, Some(job))?;
            let became = self.lets_go_of(runner, job, FILES_CHANGED)?;
            checks.hears_no_more_of(job, &tree_mark(&self.checkout));
            unanswered.times_no_more(job);
            on_earlier_files = Some(RunOnEarlierFiles { became, ..outdated });
        }
        let nth = so_far.earlier.last_run + 1;
        let restart = restart == Restart::Always;
        Ok(OwnerCheckAnswer {
            run: self.start_check(runner, asked, (restart, nth), checks, unanswered)?,
            on_earlier_files,
        })
    }

    fn lists_the_target(
        &self,
        asked: &Asked<'_>,
        run_that_stands: Option<JobId>,
    ) -> Result<bool, Error> {
        asked
            .not_yet_listed
            .lists_it_before_a_start(&asked.to_run, &self.checkout, run_that_stands)
    }

    fn lets_go_of(
        &self,
        runner: &mut CheckRunner<'_>,
        job: JobId,
        why: &str,
    ) -> Result<Became, Error> {
        let now = runner.clock.now();
        let found = load_job(runner.store.sql()?, job)?;
        runner.jobs().refuse_one_under_another_runner(&found)?;
        if self.leaves_it_to_others(runner.store, job, (Leaves::ThisCheckout, why), now)? {
            return Ok(Became::LeftToOthers);
        }
        runner.stop_since(job, why)?;
        Ok(Became::Stopped)
    }

    fn start_check(
        &self,
        runner: &mut CheckRunner<'_>,
        asked: &Asked<'_>,
        (restart, nth): (bool, u32),
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let check = &asked.to_run.check;
        let run = Run::from(check);
        let to_copy = match asked.copied_as {
            Some(name) => Some((name, files_here(&self.checkout, &self.server)?)),
            None => None,
        };
        let started_on = match &to_copy {
            Some((_, here)) => Some(here.files.clone()),
            None => self.tree_of(&self.checkout),
        };
        let package_files = match (&started_on, asked.pass_holds_for) {
            (Some(files), Some(of)) => package_files_in(files, &self.checkout, check, of)?,
            _ => None,
        };
        if let Some(files) = &started_on {
            let of_package = asked.pass_holds_for.zip(package_files.as_deref());
            let of_package = of_package.map(|(of, files)| PackageFiles {
                files: OnFiles::Here(files),
                of,
                checkout: &self.checkout,
            });
            let files = AskedFiles::here(files, of_package);
            if restart {
                checks.set_passes_aside(runner.store, &asked.to_run, files)?;
            } else if let Some(pass) = checks
                .passes_for(runner.store, &asked.to_run, files)?
                .into_iter()
                .next()
            {
                return Ok(OwnerCheckRun::AlreadyPassed {
                    check: check.name.clone(),
                    target: asked.to_run.target(),
                    by_the_whole: pass.by_the_whole,
                    earlier: pass.run,
                });
            }
        }
        let files_may_have_changed_meanwhile = self.lists_the_target(asked, None)?;
        if files_may_have_changed_meanwhile {
            return self.start_check(runner, asked, (restart, nth), checks, unanswered);
        }
        let to_join = started_on.as_deref().filter(|_| !restart);
        let given_up = to_join.map(|files| checks.given_up_on(check, files));
        let mut copy = None;
        if let Some((name, here)) = &to_copy {
            if let Some((files, given_up)) = to_join.zip(given_up.as_ref()) {
                let held = hold_starts(runner.state_dir)?;
                let joined = self.join_a_run(runner, check, files, (given_up, false))?;
                drop(held);
                if let Some(job) = joined {
                    self.begins_to_hear(asked, &job, checks);
                    return self.follow_check(runner, asked, job.id, checks, unanswered);
                }
            }
            match self.copy_for_a_check(runner, name, here)? {
                Ok(held) => copy = Some(held),
                Err(why) => {
                    return Ok(OwnerCheckRun::DidNotRun {
                        check: check.name.clone(),
                        target: asked.to_run.target(),
                        why,
                    });
                }
            }
        }
        let is_a_copy = copy.is_some();
        let dir = copy
            .as_ref()
            .map_or_else(|| self.checkout.clone(), |held| held.copy.tree());
        if let Some(readiness) = asked.readiness
            && let Some(not_ready) = self.not_ready(runner, (&check.name, &dir), readiness)
        {
            return Ok(OwnerCheckRun::NotReady {
                check: check.name.clone(),
                target: asked.to_run.target(),
                not_ready,
            });
        }
        let mut joined = None;
        let mut tries = 0;
        let begun = self.begin_once(
            runner,
            &dir,
            (asked.offered, nth),
            (&check.name, &run),
            (asked.budget, |runner: &mut CheckRunner<'_>| {
                tries += 1;
                let held = hold_starts(runner.state_dir)?;
                let Some((files, given_up)) = to_join.zip(given_up.as_ref()) else {
                    return Ok(held);
                };
                let Some(job) =
                    self.join_a_run(runner, check, files, (given_up, tries > 1 && !is_a_copy))?
                else {
                    return Ok(held);
                };
                let job = joined.insert(job).id.0;
                Err(Error::JoinedARun { job })
            }),
        );
        if let Some(job) = joined {
            self.begins_to_hear(asked, &job, checks);
            return self.follow_check(runner, asked, job.id, checks, unanswered);
        }
        match begun? {
            Ok((job, starts_held)) => {
                let started_on = started_on.filter(|files| {
                    is_a_copy || tries == 1 || self.tree_of(&self.checkout).as_ref() == Some(files)
                });
                let package_files = package_files.filter(|_| started_on.is_some());
                let files = (started_on.as_deref(), package_files.as_deref());
                self.keep_start(runner, check, job.id, files)?;
                drop(copy);
                let now = runner.clock.now();
                self.wait_for_run(runner.store, job.id, now)?;
                drop(starts_held);
                self.begins_to_hear(asked, &job, checks);
                self.follow_check(runner, asked, job.id, checks, unanswered)
            }
            Err(no_room) => Ok(OwnerCheckRun::WaitingForRoom {
                check: check.name.clone(),
                target: asked.to_run.target(),
                no_room,
            }),
        }
    }

    fn begins_to_hear(&self, asked: &Asked<'_>, job: &Job, checks: &mut OwnerChecks) {
        let of = self.offered_here(asked.offered, &asked.to_run.check);
        checks.is_to_be_heard(job.id, of);
        (asked.started)(RunToHear {
            job,
            shared: self.shared_run(job).as_ref(),
        });
    }

    fn follow_check(
        &self,
        runner: &mut CheckRunner<'_>,
        asked: &Asked<'_>,
        id: JobId,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let check = &asked.to_run.check;
        let now = runner.clock.now();
        self.wait_for_run(runner.store, id, now)?;
        let followed = load_job(runner.store.sql()?, id)?;
        let shared = self.shared_run(&followed).map(Box::new);
        let on_a_copy = FilesCopy::of_the_check_run_as(&followed).is_some();
        let run = Run {
            time_limit: followed
                .tag
                .as_deref()
                .and_then(OwnerJobTag::parse)
                .map_or(check.time_limit, |tag| tag.time_limit()),
            ..Run::from(check)
        };
        let (ran, judged, what_failed, output_tail) = match follow_job(
            runner,
            &run,
            id,
            (asked.budget, AnswersAt::TheFirstFailure),
            unanswered,
        )? {
            JobNow::Ended {
                ran,
                judged,
                what_failed,
                output_tail,
                ..
            } => (ran, judged, what_failed, output_tail),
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
                ..
            } => {
                checks.is_to_be_heard(id, self.offered_here(asked.offered, check));
                return Ok(OwnerCheckRun::Running {
                    check: name,
                    target: asked.to_run.target(),
                    job,
                    since,
                    ran,
                    time_limit,
                    output,
                    failed_so_far,
                    output_tail,
                    goes,
                    shared,
                    on_a_copy,
                });
            }
        };
        let job = load_job(runner.store.sql()?, id)?;
        let (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
        let kept = self.keep_end(runner, &check.name, &job, &judged)?;
        let now = runner.clock.now();
        self.told_the_end(runner.store, id, now)?;
        unanswered.times_no_more(id);
        checks.hears_no_more_of(id, &tree_mark(&self.checkout));
        let files_now = self.tree_of(&self.checkout);
        let elsewhere = shared.as_ref().is_some_and(|run| run.elsewhere.is_some());
        let shared = shared.map(|mut run| {
            run.files_changed_there = elsewhere && kept.ended_on != kept.started_on;
            run
        });
        Ok(OwnerCheckRun::Ended(FinishedCheck {
            check: check.name.clone(),
            target: asked.to_run.target(),
            job: id,
            what_failed,
            unsteady: unsteady_among(runner.store, check, &judged, &ran.output, None),
            reuse: (judged == Judged::Pass).then(|| match on_a_copy {
                true => kept.reuse_after_a_copy(files_now.as_deref()),
                false => kept.reuse_on(files_now.as_deref()),
            }),
            changed_since: self.changed_between(kept.started_on.as_deref(), files_now.as_deref()),
            fix: asked
                .fix
                .filter(|_| matches!(judged, Judged::Fail { .. }))
                .cloned()
                .map(Box::new),
            judged,
            ran: SignedDuration::from_millis(ran.ms),
            output: ran.output,
            output_tail,
            tests_ran,
            shared,
        }))
    }

    pub(crate) fn keep_start(
        &self,
        runner: &CheckRunner<'_>,
        check: &RunCheck,
        job: JobId,
        (started_on, package_files): (Option<&str>, Option<&str>),
    ) -> Result<(), Error> {
        runner.store.sql()?.execute(
            "INSERT INTO owner_check_run (job, session, check_name, command, time_limit_ms, memory_max, started_on, package_files) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                job.0,
                self.holder.as_deref().unwrap_or(&self.server),
                check.name,
                serde_json::to_string(&check.command)?,
                limit_ms(check.time_limit),
                memory_cap(check.memory_max),
                started_on,
                package_files
            ],
        )?;
        Ok(())
    }

    pub(crate) fn keep_end(
        &self,
        runner: &CheckRunner<'_>,
        check: &str,
        job: &Job,
        judged: &Judged,
    ) -> Result<RanOn, Error> {
        let sql = runner.store.sql()?;
        let copy = FilesCopy::of_the_check_run_as(job);
        let ended_on = match &copy {
            Some(copy) => {
                self.read_or_warn(&job.spec.dir, copy.files_a_check_left(job.id, &self.server))
            }
            None => self.tree_of(&job.spec.dir),
        };
        let kept = sql.execute(
            "UPDATE owner_check_run SET verdict = ?1, ended_on = ?2 WHERE job = ?3 AND verdict IS NULL",
            params![judged.name(), ended_on, job.id.0],
        )?;
        if let Some(copy) = &copy {
            copy.forget_what_a_check_left(job.id)?;
        }
        let ran_on = RanOn::kept(runner.store, job.id)?;
        if kept > 0 {
            tracing::info!(
                name: "check.kept_for_every_session",
                owner_session = self.server,
                check,
                job = job.id.0,
                verdict = judged.name(),
                started_on = ran_on.started_on,
                ended_on = ran_on.ended_on,
                "check.kept_for_every_session"
            );
        }
        Ok(ran_on)
    }

    pub(crate) fn tree_of(&self, checkout: &Path) -> Option<String> {
        let read = files_as_they_stand(checkout, &self.server).map(Some);
        self.read_or_warn(checkout, read)
    }

    fn read_or_warn(&self, checkout: &Path, read: Result<Option<String>, Error>) -> Option<String> {
        match read {
            Ok(tree) => tree,
            Err(error) => {
                tracing::warn!(
                    name: "check.checkout_tree_unread",
                    owner_session = self.server,
                    checkout = %checkout.display(),
                    why = %error,
                    "check.checkout_tree_unread"
                );
                None
            }
        }
    }
}

fn runs_on_a_copy(store: &Store, job: JobId) -> Result<bool, Error> {
    let job = load_job(store.sql()?, job)?;
    Ok(FilesCopy::of_the_check_run_as(&job).is_some())
}

pub(crate) fn files_of(store: &Store, job: JobId, tree: &str) -> Result<FilesOfRun, Error> {
    Ok(match RanOn::kept(store, job)?.started_on {
        Some(started_on) if started_on == tree => FilesOfRun::AsTheyStand,
        Some(_) => FilesOfRun::ChangedSince,
        None => FilesOfRun::Unknown,
    })
}

#[derive(Debug, Default)]
pub(crate) struct RanOn {
    pub(crate) started_on: Option<String>,
    package_files: Option<String>,
    ended_on: Option<String>,
    pub(crate) passed: bool,
    pub(crate) gave_no_verdict: bool,
}

impl RanOn {
    pub(crate) fn kept(store: &Store, job: JobId) -> Result<RanOn, Error> {
        Ok(store
            .sql()?
            .query_row(
                "SELECT started_on, ended_on, verdict IS 'pass', verdict IS 'no_verdict', package_files FROM owner_check_run WHERE job = ?1",
                params![job.0],
                |row| {
                    Ok(RanOn {
                        started_on: row.get(0)?,
                        ended_on: row.get(1)?,
                        passed: row.get(2)?,
                        gave_no_verdict: row.get(3)?,
                        package_files: row.get(4)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    fn reuse_on(&self, files_now: Option<&str>) -> Reuse {
        match (&self.started_on, files_now) {
            (Some(started_on), Some(now)) if started_on == now => self.reuse(),
            (Some(_), Some(_)) => Reuse::FilesChanged,
            _ => Reuse::FilesUnknown,
        }
    }

    fn reuse_after_a_copy(&self, files_now: Option<&str>) -> Reuse {
        match self.reuse() {
            Reuse::FilesChanged => Reuse::ChangedByItsRun,
            Reuse::WhileFilesStay if self.started_on.as_deref() != files_now => {
                Reuse::ForTheFilesAskedAbout
            }
            other => other,
        }
    }

    pub(crate) fn reuse(&self) -> Reuse {
        match (&self.started_on, &self.ended_on) {
            (Some(started_on), Some(ended_on)) if started_on == ended_on => {
                if a_commit_can_hold(ended_on) {
                    Reuse::WhileFilesStay
                } else {
                    Reuse::ByNoGateWithSubmodulesEdited
                }
            }
            (Some(_), Some(_)) => Reuse::FilesChanged,
            _ => Reuse::FilesUnknown,
        }
    }
}
