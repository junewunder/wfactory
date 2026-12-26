mod all_needed;
pub(crate) mod target;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, NoRoom, load_job};
use os::Os;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::UnitId;

use crate::Error;
use crate::already_passed::{EarlierPass, OnFiles, VerdictsOnFiles};
use crate::check::{Judged, RunCheck, limit_ms, memory_cap};
use crate::check_answer::check_and_target;
use crate::check_fix::CheckFix;
use crate::check_wait::{Leaves, SharedRun, hold_starts};
use crate::command::Run;
use crate::each_package::{package_asked_for, packages_in};
use crate::files_here::{a_commit_can_hold, files_as_they_stand, git_tree_of};
use crate::finished_check::{FinishedCheck, Reuse};
use crate::how_it_goes::HowItGoes;
use crate::needed_checks::{FilesOfRun, OnTheseFiles, OwnerCheck};
use crate::owner::{EarlierRuns, OwnerJobTag, OwnerScope};
use crate::ready_first::{NotReady, Readiness};
use crate::session_jobs::{JobNow, follow_job};
use crate::tests_ran::MustRunTests;
use crate::tools::{Budget, CheckRunner, RESTARTED, RunAsk, Unanswered};
use crate::tree_asked::tree_mark;
use crate::unsteady::unsteady_among;
use target::{ONLY_THE_TARGET, ToRun};

pub use all_needed::{ALL_NEEDED, AllNeededAsk, AllNeededRun, NeededWait, RunNotCounted};
pub use target::CheckTarget;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EarlierRun {
    pub unit: Option<UnitId>,
    pub job: JobId,
    pub at: Timestamp,
    pub output: PathBuf,
}

impl EarlierRun {
    pub fn in_words(&self) -> String {
        self.as_a_pass().in_words()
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerChecks {
    unreported: BTreeSet<(JobId, OfferedIn)>,
    set_aside: BTreeMap<CheckedFiles, BTreeSet<JobId>>,
}

pub(crate) fn on_record(
    store: &mut Store,
    check: &RunCheck,
    files: OnFiles<'_>,
) -> Result<OnTheseFiles, Error> {
    let Some(latest) = VerdictsOnFiles::of(store, check, files)?.latest() else {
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

    pub fn has_one_not_heard_to_its_end(&self) -> bool {
        !self.unreported.is_empty()
    }

    pub(crate) fn verdict_on(
        &self,
        store: &mut Store,
        check: &RunCheck,
        tree: &str,
    ) -> Result<OnTheseFiles, Error> {
        Ok(match on_record(store, check, OnFiles::Here(tree))? {
            OnTheseFiles::Passed(run) if self.is_set_aside(check, tree, run.job) => {
                OnTheseFiles::PassSetAside(run)
            }
            recorded => recorded,
        })
    }

    fn is_set_aside(&self, check: &RunCheck, tree: &str, job: JobId) -> bool {
        self.set_aside
            .get(&CheckedFiles::of(check, tree))
            .is_some_and(|jobs| jobs.contains(&job))
    }

    fn passes_for(
        &self,
        store: &mut Store,
        to_run: &ToRun,
        tree: &str,
    ) -> Result<Vec<PassFor>, Error> {
        let own = self.verdict_on(store, &to_run.check, tree)?;
        let mut passes = Vec::new();
        if to_run.check.must_run_tests != MustRunTests::Always
            && let Some(part) = &to_run.part
            && let OnTheseFiles::Passed(run) = self.verdict_on(store, &part.whole, tree)?
            && !self.is_set_aside(&to_run.check, tree, run.job)
            && !matches!(&own, OnTheseFiles::Failed(failed) if failed.at >= run.at)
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
        &mut self,
        store: &mut Store,
        to_run: &ToRun,
        tree: &str,
    ) -> Result<(), Error> {
        let passes = self.passes_for(store, to_run, tree)?;
        if !passes.is_empty() {
            self.set_aside
                .entry(CheckedFiles::of(&to_run.check, tree))
                .or_default()
                .extend(passes.iter().map(|pass| pass.run.job));
        }
        Ok(())
    }

    fn unreported_run_of(&self, asked: &OfferedIn) -> Option<JobId> {
        self.unreported
            .iter()
            .find(|(_, of)| of == asked)
            .map(|(job, _)| *job)
    }

    fn is_to_hear(&self, job: JobId, tree: &str) -> bool {
        self.unreported
            .iter()
            .any(|(to_hear, of)| *to_hear == job && of.tree == tree)
    }

    fn hears_no_more_of(&mut self, job: JobId, tree: &str) {
        self.unreported
            .retain(|(to_hear, of)| *to_hear != job || of.tree != tree);
    }

    fn given_up_on(&self, check: &RunCheck, tree: &str) -> BTreeSet<JobId> {
        self.set_aside
            .get(&CheckedFiles::of(check, tree))
            .cloned()
            .unwrap_or_default()
    }

    fn gives_up_on(&mut self, check: &RunCheck, tree: &str, job: JobId) {
        self.set_aside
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
        output_tail: String,
        goes: Box<HowItGoes>,
        shared: Option<Box<SharedRun>>,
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
                output_tail,
                goes,
                shared,
            } => format!(
                "the check {} is still running: {}. Call run_check with {} to keep waiting for this run; do not poll it with sleep in Bash. Full output for job {job} is in {}. {} Its output so far ends:\n{output_tail}",
                check_and_target(check, target.as_deref()),
                how_long_it_goes_on(*since, *ran, *time_limit, shared.as_deref()),
                the_same(target.as_deref()),
                output.display(),
                goes.in_words()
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
        }
    }

    pub fn verdict(&self) -> &'static str {
        match self {
            OwnerCheckRun::AlreadyPassed { .. } => "already_passed",
            OwnerCheckRun::Ended(finished) => finished.judged.name(),
            OwnerCheckRun::Running { .. } => "running",
            OwnerCheckRun::WaitingForRoom { .. } => "waiting_for_room",
            OwnerCheckRun::NotReady { .. } => "no_verdict",
        }
    }

    pub fn job(&self) -> Option<JobId> {
        match self {
            OwnerCheckRun::AlreadyPassed { earlier, .. } => Some(earlier.job),
            OwnerCheckRun::Ended(finished) => Some(finished.job),
            OwnerCheckRun::Running { job, .. } => Some(*job),
            OwnerCheckRun::WaitingForRoom { .. } | OwnerCheckRun::NotReady { .. } => None,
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
    fix: Option<&'a CheckFix>,
    readiness: Option<&'a Readiness>,
    offered: usize,
    budget: Budget,
    started: &'a dyn Fn(RunToHear<'_>),
}

impl OwnerScope {
    pub fn check_names(&self) -> Vec<String> {
        self.may_run
            .iter()
            .map(OwnerCheck::name_to_ask_for)
            .collect()
    }

    pub fn may_be_asked_for(&self, name: &str) -> bool {
        self.may_run.iter().any(|check| check.is_asked_for_by(name))
    }

    pub(crate) fn check_asked_for(&self, name: &str) -> Result<(usize, OwnerCheck), Error> {
        let whole = |check: &OwnerCheck| !check.runs_for_each_package() && check.run.name == name;
        if let Some((index, check)) = self.may_run.iter().enumerate().find(|(_, one)| whole(one)) {
            return Ok((index, check.clone()));
        }
        let mut found = Vec::new();
        for (index, check) in self.may_run.iter().enumerate() {
            let (Some(packages), Some(_)) = (check.packages(), package_asked_for(&check.run, name))
            else {
                continue;
            };
            let files = files_as_they_stand(&self.checkout, &self.server)?;
            for package in packages_in(packages.workspace, &self.checkout, git_tree_of(&files))? {
                let on_it = check.on_one_package(&package);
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

    pub fn run_check(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        self.run_check_telling(runner, ask, checks, unanswered, &|_| {})
    }

    pub fn run_check_on(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        target: Option<&str>,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        self.run_part_telling(runner, (ask, target), checks, unanswered, &|_| {})
    }

    pub fn run_check_telling(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckRun, Error> {
        self.run_part_telling(runner, (ask, None), checks, unanswered, started)
    }

    fn run_part_telling(
        &self,
        runner: &mut CheckRunner<'_>,
        (ask, target): (&RunAsk, Option<&str>),
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckRun, Error> {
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
        (index, check): (usize, &OwnerCheck),
        (ask, target): (&RunAsk, Option<&str>),
        (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
        started: &dyn Fn(RunToHear<'_>),
    ) -> Result<OwnerCheckRun, Error> {
        let span = tracing::info_span!(
            "owner_check",
            owner_session = self.server,
            check = check.run.name,
            target
        );
        let _entered = span.enter();
        let asked = Asked {
            to_run: ToRun::of(check, target, &self.checkout)?,
            fix: check.fix(),
            readiness: check.readiness(),
            offered: self.offer_of_check(index),
            budget: Budget::start(runner.clock, ask.wait),
            started,
        };
        let answer = self.answer_check(runner, &asked, ask.restart, checks, unanswered)?;
        tracing::info!(
            name: "check.tried_by_owner_session",
            owner_session = self.server,
            check = check.run.name,
            target,
            job = answer.job().map(|job| job.0),
            verdict = answer.verdict(),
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
        restart: bool,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let check = &asked.to_run.check;
        let run = Run::from(check);
        let now = runner.clock.now();
        let so_far =
            self.runs_so_far((runner.store, runner.os), now, asked.offered, check, checks)?;
        if restart {
            let here = (Leaves::ThisCheckout, RESTARTED);
            if let Some(job) = so_far.earlier.live {
                let found = load_job(runner.store.sql()?, job)?;
                runner.jobs().refuse_one_under_another_runner(&found)?;
                if !self.leaves_it_to_others(runner.store, job, here, now)? {
                    runner.stop_to_restart(job)?;
                }
            }
            for job in [so_far.earlier.live, so_far.unreported]
                .into_iter()
                .flatten()
            {
                if let Some(files) = RanOn::kept(runner.store, job)?.started_on {
                    checks.gives_up_on(check, &files, job);
                }
                checks.hears_no_more_of(job, &tree_mark(&self.checkout));
                unanswered.ran.remove(&job);
            }
        } else if let Some(job) = so_far.to_hear() {
            return self.follow_check(runner, asked, job, checks, unanswered);
        }
        let started_on = self.tree_of(&self.checkout);
        if let Some(tree) = &started_on {
            if restart {
                checks.set_passes_aside(runner.store, &asked.to_run, tree)?;
            } else if let Some(pass) = checks
                .passes_for(runner.store, &asked.to_run, tree)?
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
        if let Some(readiness) = asked.readiness
            && let Some(not_ready) = self.not_ready(runner, &check.name, readiness)
        {
            return Ok(OwnerCheckRun::NotReady {
                check: check.name.clone(),
                target: asked.to_run.target(),
                not_ready,
            });
        }
        let nth = so_far.earlier.last_run + 1;
        let to_join = started_on.as_deref().filter(|_| !restart);
        let given_up = to_join.map(|files| checks.given_up_on(check, files));
        let mut joined = None;
        let mut tries = 0;
        let begun = self.begin_once(
            runner,
            &self.checkout,
            (asked.offered, nth),
            (&check.name, &run),
            (asked.budget, |runner: &mut CheckRunner<'_>| {
                tries += 1;
                let held = hold_starts(runner.state_dir)?;
                let Some((files, given_up)) = to_join.zip(given_up.as_ref()) else {
                    return Ok(held);
                };
                let Some(job) = self.join_a_run(runner, check, files, (given_up, tries > 1))?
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
                    tries == 1 || self.tree_of(&self.checkout).as_ref() == Some(files)
                });
                self.keep_start(runner, check, job.id, started_on.as_deref())?;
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
        checks.unreported.insert((
            job.id,
            self.offered_here(asked.offered, &asked.to_run.check),
        ));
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
        let run = Run {
            time_limit: followed
                .tag
                .as_deref()
                .and_then(OwnerJobTag::parse)
                .map_or(check.time_limit, |tag| tag.time_limit()),
            ..Run::from(check)
        };
        let (ran, judged, what_failed, output_tail) =
            match follow_job(runner, &run, id, asked.budget, unanswered)? {
                JobNow::Ended {
                    ran,
                    judged,
                    what_failed,
                    output_tail,
                } => (ran, judged, what_failed, output_tail),
                JobNow::Running {
                    name,
                    job,
                    since,
                    ran,
                    time_limit,
                    output,
                    output_tail,
                    goes,
                } => {
                    checks
                        .unreported
                        .insert((id, self.offered_here(asked.offered, check)));
                    return Ok(OwnerCheckRun::Running {
                        check: name,
                        target: asked.to_run.target(),
                        job,
                        since,
                        ran,
                        time_limit,
                        output,
                        output_tail,
                        goes,
                        shared,
                    });
                }
            };
        let job = load_job(runner.store.sql()?, id)?;
        let (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
        let kept = self.keep_end(runner, check, &job, &judged)?;
        let now = runner.clock.now();
        self.told_the_end(runner.store, id, now)?;
        unanswered.ran.remove(&id);
        checks.hears_no_more_of(id, &tree_mark(&self.checkout));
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
            reuse: (judged == Judged::Pass)
                .then(|| kept.reuse_on(self.tree_of(&self.checkout).as_deref())),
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
        started_on: Option<&str>,
    ) -> Result<(), Error> {
        runner.store.sql()?.execute(
            "INSERT INTO owner_check_run (job, session, check_name, command, time_limit_ms, memory_max, started_on) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                job.0,
                self.holder.as_deref().unwrap_or(&self.server),
                check.name,
                serde_json::to_string(&check.command)?,
                limit_ms(check.time_limit),
                memory_cap(check.memory_max),
                started_on
            ],
        )?;
        Ok(())
    }

    pub(crate) fn keep_end(
        &self,
        runner: &CheckRunner<'_>,
        check: &RunCheck,
        job: &Job,
        judged: &Judged,
    ) -> Result<RanOn, Error> {
        let sql = runner.store.sql()?;
        let ended_on = self.tree_of(&job.spec.dir);
        let kept = sql.execute(
            "UPDATE owner_check_run SET verdict = ?1, ended_on = ?2 WHERE job = ?3 AND verdict IS NULL",
            params![judged.name(), ended_on, job.id.0],
        )?;
        let ran_on = RanOn::kept(runner.store, job.id)?;
        if kept > 0 {
            tracing::info!(
                name: "check.kept_for_every_session",
                owner_session = self.server,
                check = check.name,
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
        match files_as_they_stand(checkout, &self.server) {
            Ok(tree) => Some(tree),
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
    ended_on: Option<String>,
    pub(crate) passed: bool,
    pub(crate) gave_no_verdict: bool,
}

impl RanOn {
    pub(crate) fn kept(store: &Store, job: JobId) -> Result<RanOn, Error> {
        Ok(store
            .sql()?
            .query_row(
                "SELECT started_on, ended_on, verdict IS 'pass', verdict IS 'no_verdict' FROM owner_check_run WHERE job = ?1",
                params![job.0],
                |row| {
                    Ok(RanOn {
                        started_on: row.get(0)?,
                        ended_on: row.get(1)?,
                        passed: row.get(2)?,
                        gave_no_verdict: row.get(3)?,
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
