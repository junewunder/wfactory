use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, NoRoom};
use rusqlite::{OptionalExtension, params};

use crate::Error;
use crate::already_passed::{EarlierPass, already_passed};
use crate::check::{Judged, RunCheck, limit_ms, memory_cap, verdict_of};
use crate::command::Run;
use crate::finished_check::{FinishedCheck, Reuse};
use crate::owner::OwnerScope;
use crate::session_jobs::{JobNow, follow_job};
use crate::tools::{
    Budget, CheckRunner, RESTARTED, RunAsk, SESSION_ACTOR, Unanswered, ended_job, tree_as_it_stands,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerChecks {
    unreported: BTreeMap<JobId, usize>,
}

impl OwnerChecks {
    pub fn new() -> OwnerChecks {
        OwnerChecks::default()
    }

    fn unreported_run_of(&self, offered: usize) -> Option<JobId> {
        self.unreported
            .iter()
            .find(|(_, of)| **of == offered)
            .map(|(job, _)| *job)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerCheckRun {
    AlreadyPassed {
        check: String,
        earlier: EarlierPass,
        output: Option<PathBuf>,
    },
    Ended(FinishedCheck),
    Running {
        check: String,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
        output_tail: String,
    },
    WaitingForRoom {
        check: String,
        no_room: Box<NoRoom>,
    },
}

fn whole_seconds(duration: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(duration.as_secs())
}

impl OwnerCheckRun {
    pub fn in_words(&self) -> String {
        match self {
            OwnerCheckRun::AlreadyPassed {
                check,
                earlier,
                output,
            } => {
                let output = output.as_ref().map_or_else(String::new, |output| {
                    format!(" Its full output is in {}.", output.display())
                });
                format!(
                    "the check {check} was not run: {}.{output} To run it on these files anyway, call run_check with restart.",
                    earlier.in_words()
                )
            }
            OwnerCheckRun::Ended(finished) => finished.in_words(),
            OwnerCheckRun::Running {
                check,
                job,
                since,
                ran,
                time_limit,
                output,
                output_tail,
            } => format!(
                "the check {check} is still running: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}, or when this session ends. Call run_check with the same check to keep waiting for this run; do not poll it with sleep in Bash. Full output for job {job} is in {}. Its output so far ends:\n{output_tail}",
                whole_seconds(*ran),
                output.display()
            ),
            OwnerCheckRun::WaitingForRoom { check, no_room } => format!(
                "the check {check} has not started: {no_room}. Call run_check with the same check to try again."
            ),
        }
    }

    pub fn verdict(&self) -> &'static str {
        match self {
            OwnerCheckRun::AlreadyPassed { .. } => "already_passed",
            OwnerCheckRun::Ended(finished) => finished.judged.name(),
            OwnerCheckRun::Running { .. } => "running",
            OwnerCheckRun::WaitingForRoom { .. } => "waiting_for_room",
        }
    }

    pub fn job(&self) -> Option<JobId> {
        match self {
            OwnerCheckRun::AlreadyPassed { earlier, .. } => earlier.job,
            OwnerCheckRun::Ended(finished) => Some(finished.job),
            OwnerCheckRun::Running { job, .. } => Some(*job),
            OwnerCheckRun::WaitingForRoom { .. } => None,
        }
    }
}

struct Asked<'a> {
    check: &'a RunCheck,
    offered: usize,
    budget: Budget,
}

impl OwnerScope {
    pub fn check_names(&self) -> Vec<&str> {
        self.may_run
            .iter()
            .map(|check| check.name.as_str())
            .collect()
    }

    pub fn run_check(
        &self,
        runner: &mut CheckRunner<'_>,
        ask: &RunAsk,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let Some((index, check)) = self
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
            "owner_check",
            owner_session = self.server,
            check = check.name
        );
        let _entered = span.enter();
        let asked = Asked {
            check,
            offered: self.offer_of_check(index),
            budget: Budget::start(runner.clock, ask.wait),
        };
        let answer = self.answer_check(runner, &asked, ask.restart, checks, unanswered)?;
        tracing::info!(
            name: "check.tried_by_owner_session",
            owner_session = self.server,
            check = check.name,
            job = answer.job().map(|job| job.0),
            verdict = answer.verdict(),
            "check.tried_by_owner_session"
        );
        Ok(answer)
    }

    fn answer_check(
        &self,
        runner: &mut CheckRunner<'_>,
        asked: &Asked<'_>,
        restart: bool,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let check = asked.check;
        let run = Run::from(check);
        let earlier = self.earlier_runs(runner, asked.offered, &run)?;
        let unreported = checks.unreported_run_of(asked.offered);
        if restart {
            if let Some(job) = earlier.live {
                let now = runner.clock.now();
                runner.jobs().stop(job, SESSION_ACTOR, RESTARTED, now)?;
            }
            for job in [earlier.live, unreported].into_iter().flatten() {
                checks.unreported.remove(&job);
                unanswered.ran.remove(&job);
            }
        } else if let Some(job) = unreported.or(earlier.live) {
            return self.follow_check(runner, asked, job, checks, unanswered);
        }
        let started_on = self.tree_of(&self.checkout);
        if !restart
            && let Some(tree) = &started_on
            && let Some(earlier) = already_passed(runner.store, check, tree)?
        {
            let output = match earlier.job {
                Some(job) => Some(jobs::load_job(runner.store.sql()?, job)?.spec.output),
                None => None,
            };
            return Ok(OwnerCheckRun::AlreadyPassed {
                check: check.name.clone(),
                earlier,
                output,
            });
        }
        let nth = earlier.last_run + 1;
        match self.begin(runner, asked.offered, &run, nth, asked.budget)? {
            Ok(job) => {
                self.keep_start(runner, check, job.id, started_on.as_deref())?;
                checks.unreported.insert(job.id, asked.offered);
                self.follow_check(runner, asked, job.id, checks, unanswered)
            }
            Err(no_room) => Ok(OwnerCheckRun::WaitingForRoom {
                check: check.name.clone(),
                no_room,
            }),
        }
    }

    fn follow_check(
        &self,
        runner: &mut CheckRunner<'_>,
        asked: &Asked<'_>,
        id: JobId,
        checks: &mut OwnerChecks,
        unanswered: &mut Unanswered,
    ) -> Result<OwnerCheckRun, Error> {
        let check = asked.check;
        let run = Run::from(check);
        let (ran, output_tail) = match follow_job(runner, &run, id, asked.budget, unanswered)? {
            JobNow::Ended { ran, output_tail } => (ran, output_tail),
            JobNow::Running {
                name,
                job,
                since,
                ran,
                time_limit,
                output,
                output_tail,
            } => {
                checks.unreported.insert(id, asked.offered);
                return Ok(OwnerCheckRun::Running {
                    check: name,
                    job,
                    since,
                    ran,
                    time_limit,
                    output,
                    output_tail,
                });
            }
        };
        let job = jobs::load_job(runner.store.sql()?, id)?;
        let (ending, stopped_past_limit) = ended_job(&job, runner.store)?;
        let judged = verdict_of(&ending, stopped_past_limit, check.time_limit);
        let kept = self.keep_end(runner, check, &job, &judged)?;
        unanswered.ran.remove(&id);
        checks.unreported.remove(&id);
        Ok(OwnerCheckRun::Ended(FinishedCheck {
            check: check.name.clone(),
            job: id,
            reuse: (judged == Judged::Pass).then(|| kept.reuse()),
            judged,
            ran: SignedDuration::from_millis(ran.ms),
            output: ran.output,
            output_tail,
        }))
    }

    fn keep_start(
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

    fn keep_end(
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
        let ran_on = sql
            .query_row(
                "SELECT started_on, ended_on FROM owner_check_run WHERE job = ?1",
                params![job.id.0],
                |row| {
                    Ok(RanOn {
                        started_on: row.get(0)?,
                        ended_on: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default();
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

    fn tree_of(&self, checkout: &Path) -> Option<String> {
        match tree_as_it_stands(checkout, &self.server) {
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

#[derive(Debug, Default)]
struct RanOn {
    started_on: Option<String>,
    ended_on: Option<String>,
}

impl RanOn {
    fn reuse(&self) -> Reuse {
        match (&self.started_on, &self.ended_on) {
            (Some(started_on), Some(ended_on)) if started_on == ended_on => Reuse::WhileFilesStay,
            (Some(_), Some(_)) => Reuse::FilesChanged,
            _ => Reuse::FilesUnknown,
        }
    }
}
