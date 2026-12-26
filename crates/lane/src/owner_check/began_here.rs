use std::collections::BTreeSet;

use jiff::SignedDuration;
use jobs::{Job, JobId, load_job};
use rusqlite::{OptionalExtension, params};

use super::all_needed::has_stopped;
use super::{FinishedCheck, NeededWait, OwnerCheckRun, OwnerChecks, RunNotCounted, files_of};
use crate::Error;
use crate::check::Judged;
use crate::check_wait::Leaves;
use crate::needed_checks::FilesOfRun;
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::tools::{Budget, CheckRunner, Restart, RunAsk, SESSION_ACTOR, Unanswered};
use crate::tree_asked::{real, tree_mark};

const FILES_ARE_PUT_BACK: &str = "the files it runs on are put back";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunsHere {
    GoOn,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeganHere {
    NothingLeft,
    WentOnToTheEnd(Vec<FinishedCheck>),
    Waits(Box<NeededWait>),
}

impl OwnerScope {
    pub fn settles_what_began_here(
        &self,
        runner: &mut CheckRunner<'_>,
        runs_here: RunsHere,
        wait: SignedDuration,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<BeganHere, Error> {
        let budget = Budget::start(runner.clock, wait);
        let mut followed = BTreeSet::new();
        let mut ended = Vec::new();
        while let Some(job) = self.first_unsettled_here(runner)? {
            let goes_on = runs_here == RunsHere::GoOn
                && !followed.contains(&job.id)
                && self.hears_or_runs(runner, &job, checks)?;
            let Some(check) = self.check_run_as(&job).filter(|_| goes_on) else {
                let waits = self.clears(runner, job.id, budget, (&mut *checks, &mut *unanswered));
                if let Some(run) = waits? {
                    return Ok(BeganHere::Waits(Box::new(NeededWait::ToStop(run))));
                }
                continue;
            };
            followed.insert(job.id);
            let ask = RunAsk {
                check: check.name,
                wait: budget.left(runner.clock),
                restart: Restart::Never,
            };
            match self.run_check(runner, &ask, checks, unanswered)?.run {
                OwnerCheckRun::Ended(finished) => ended.push(finished),
                waits @ (OwnerCheckRun::Running { .. } | OwnerCheckRun::WaitingForRoom { .. }) => {
                    return Ok(BeganHere::Waits(Box::new(NeededWait::For(waits))));
                }
                OwnerCheckRun::AlreadyPassed { .. }
                | OwnerCheckRun::NotReady { .. }
                | OwnerCheckRun::NotCopied { .. } => {}
            }
        }
        Ok(match followed.is_empty() {
            true => BeganHere::NothingLeft,
            false => BeganHere::WentOnToTheEnd(ended),
        })
    }

    fn first_unsettled_here(&self, runner: &mut CheckRunner<'_>) -> Result<Option<Job>, Error> {
        let first = runner
            .store
            .sql()?
            .query_row(
                "SELECT job.id FROM job LEFT JOIN owner_check_run AS run ON run.job = job.id
                 WHERE (job.ended_at IS NULL OR (run.job IS NOT NULL AND run.verdict IS NULL))
                   AND substr(job.tag, 1, length(?1)) = ?1
                   AND json_extract(job.spec, '$.dir') IN (?2, ?3)
                 ORDER BY job.id LIMIT 1",
                params![
                    OwnerJobTag::PREFIX,
                    self.checkout.to_string_lossy(),
                    real(&self.checkout).to_string_lossy()
                ],
                |row| row.get(0).map(JobId),
            )
            .optional()?;
        let Some(first) = first else {
            return Ok(None);
        };
        let now = runner.clock.now();
        Ok(Some(runner.jobs().observe(first, now)?))
    }

    fn hears_or_runs(
        &self,
        runner: &CheckRunner<'_>,
        job: &Job,
        checks: &OwnerChecks,
    ) -> Result<bool, Error> {
        if checks.is_to_hear(job.id, &tree_mark(&self.checkout)) {
            return Ok(true);
        }
        let started = self.started(runner.store.sql()?)?;
        Ok(OwnerScope::live(job) && started.iter().any(|(_, own)| own.id == job.id))
    }

    fn clears(
        &self,
        runner: &mut CheckRunner<'_>,
        id: JobId,
        budget: Budget,
        (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
    ) -> Result<Option<RunNotCounted>, Error> {
        let now = runner.clock.now();
        let job = load_job(runner.store.sql()?, id)?;
        runner.jobs().refuse_one_under_another_runner(&job)?;
        let live = OwnerScope::live(&job);
        let leaves = (Leaves::ThisCheckout, FILES_ARE_PUT_BACK);
        let left_to_others = self.leaves_it_to_others(runner.store, id, leaves, now)? && live;
        if live && !left_to_others {
            runner
                .jobs()
                .stop(id, SESSION_ACTOR, FILES_ARE_PUT_BACK, now)?;
        }
        checks.hears_no_more_of(id, &tree_mark(&self.checkout));
        unanswered.times_no_more(id);
        let name = self
            .check_run_as(&job)
            .map_or_else(|| job.spec.command.join(" "), |check| check.name);
        if has_stopped(runner, id, budget)? {
            let why = String::from(FILES_ARE_PUT_BACK);
            let ended = load_job(runner.store.sql()?, id)?;
            self.keep_end(runner, &name, &ended, &Judged::NoVerdict { why })?;
            return Ok(None);
        }
        let started_on = match self.tree_of(&self.checkout) {
            Some(files) => files_of(runner.store, id, &files)?,
            None => FilesOfRun::Unknown,
        };
        Ok(Some(RunNotCounted {
            check: name,
            job: id,
            started_on,
            left_to_others,
        }))
    }
}
