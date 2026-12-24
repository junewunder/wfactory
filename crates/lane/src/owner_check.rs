use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs, NoRoom, load_job};
use serde::Serialize;
use store::Store;

use crate::Error;
use crate::already_passed::latest_verdict;
use crate::check::{Judged, RunCheck, verdict_of};
use crate::command::Run;
use crate::needed_checks::{FilesOfRun, OnTheseFiles};
use crate::owner::{EarlierRuns, OwnerScope};
use crate::session_jobs::{JobNow, follow_job};
use crate::tools::{
    Budget, CheckRunner, RESTARTED, RunAsk, SESSION_ACTOR, Unanswered, ended_job, tree_as_it_stands,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EarlierRun {
    pub job: JobId,
    pub at: Timestamp,
    pub output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RanOn {
    command: Vec<String>,
    tree: String,
}

impl RanOn {
    fn of(check: &RunCheck, tree: &str) -> RanOn {
        RanOn {
            command: check.command.clone(),
            tree: tree.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EarlierVerdict {
    passed: bool,
    run: EarlierRun,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Unreported {
    offered: usize,
    started_on: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EndedOn {
    pub(crate) tree: String,
    pub(crate) files_stayed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerChecks {
    ended: BTreeMap<JobId, EndedOn>,
    unreported: BTreeMap<JobId, Unreported>,
    verdicts: BTreeMap<RanOn, EarlierVerdict>,
    set_aside: BTreeMap<RanOn, JobId>,
}

impl OwnerChecks {
    pub fn new() -> OwnerChecks {
        OwnerChecks::default()
    }

    pub(crate) fn verdict_on(
        &self,
        store: &mut Store,
        check: &RunCheck,
        tree: &str,
    ) -> Result<OnTheseFiles, Error> {
        let on = RanOn::of(check, tree);
        let latest = recorded_verdict(store, check, tree)?
            .into_iter()
            .chain(self.verdicts.get(&on).cloned())
            .max_by_key(|earlier| (earlier.run.at, !earlier.passed));
        Ok(match latest {
            None => OnTheseFiles::NeverRan,
            Some(EarlierVerdict { passed: false, run }) => OnTheseFiles::Failed(run),
            Some(EarlierVerdict { passed: true, run }) => {
                if self.set_aside.get(&on) == Some(&run.job) {
                    OnTheseFiles::PassSetAside(run)
                } else {
                    OnTheseFiles::Passed(run)
                }
            }
        })
    }

    fn set_pass_aside(
        &mut self,
        store: &mut Store,
        check: &RunCheck,
        tree: &str,
    ) -> Result<(), Error> {
        if let OnTheseFiles::Passed(run) = self.verdict_on(store, check, tree)? {
            self.set_aside.insert(RanOn::of(check, tree), run.job);
        }
        Ok(())
    }

    pub(crate) fn files_of(&self, job: JobId, tree: &str) -> FilesOfRun {
        match self
            .unreported
            .get(&job)
            .and_then(|run| run.started_on.as_deref())
        {
            Some(started_on) if started_on == tree => FilesOfRun::AsTheyStand,
            Some(_) => FilesOfRun::ChangedSince,
            None => FilesOfRun::Unknown,
        }
    }

    pub(crate) fn ended_on(&self, job: JobId) -> Option<&EndedOn> {
        self.ended.get(&job)
    }

    fn stopped_before_its_end(&mut self, job: JobId) {
        if let Some(tree) = self.unreported.remove(&job).and_then(|run| run.started_on) {
            self.ended.insert(
                job,
                EndedOn {
                    tree,
                    files_stayed: false,
                },
            );
        }
    }

    fn unreported_run_of(&self, offered: usize) -> Option<JobId> {
        self.unreported
            .iter()
            .find(|(_, run)| run.offered == offered)
            .map(|(job, _)| *job)
    }
}

fn recorded_verdict(
    store: &mut Store,
    check: &RunCheck,
    tree: &str,
) -> Result<Option<EarlierVerdict>, Error> {
    let Some(latest) = latest_verdict(store, check, tree)? else {
        return Ok(None);
    };
    let Some(job) = latest.run.job else {
        return Ok(None);
    };
    Ok(Some(EarlierVerdict {
        passed: latest.passed,
        run: EarlierRun {
            job,
            at: latest.run.at,
            output: load_job(store.sql()?, job)?.spec.output,
        },
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassReuse {
    WhileFilesStay,
    FilesChanged,
    FilesUnknown,
}

impl PassReuse {
    fn in_words(self) -> &'static str {
        match self {
            PassReuse::WhileFilesStay => {
                " While the files stay as they are, run_check answers with this pass and starts nothing."
            }
            PassReuse::FilesChanged => {
                " This pass is not reused: the files changed while it ran, counting untracked ones git does not ignore. Call run_check again to check them as they are now."
            }
            PassReuse::FilesUnknown => {
                " This pass is not reused: which files it ran on could not be read."
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerCheckRun {
    AlreadyPassed {
        check: String,
        earlier: EarlierRun,
    },
    Ended {
        check: String,
        job: JobId,
        judged: Judged,
        ran: SignedDuration,
        output: PathBuf,
        output_tail: String,
        reuse: Option<PassReuse>,
    },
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
            OwnerCheckRun::AlreadyPassed { check, earlier } => format!(
                "the check {check} was not run: it already passed on exactly these files, as job {} at {}. Its full output is in {}. To run it on these files anyway, call run_check with restart.",
                earlier.job,
                earlier.at,
                earlier.output.display()
            ),
            OwnerCheckRun::Ended {
                check,
                job,
                judged,
                ran,
                output,
                output_tail,
                reuse,
            } => {
                let verdict = match judged {
                    Judged::Pass => String::from("passed"),
                    Judged::Fail { why, .. } => format!("failed: {why}"),
                    Judged::NoVerdict { why } => format!("gave no verdict: {why}"),
                };
                format!(
                    "the check {check} {verdict}. It ran {:#}.{} Full output for job {job} is in {}.\n{output_tail}",
                    whole_seconds(*ran),
                    reuse.map_or("", PassReuse::in_words),
                    output.display()
                )
            }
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
            OwnerCheckRun::Ended { judged, .. } => match judged {
                Judged::Pass => "pass",
                Judged::Fail { .. } => "fail",
                Judged::NoVerdict { .. } => "no_verdict",
            },
            OwnerCheckRun::Running { .. } => "running",
            OwnerCheckRun::WaitingForRoom { .. } => "waiting_for_room",
        }
    }

    pub fn job(&self) -> Option<JobId> {
        match self {
            OwnerCheckRun::AlreadyPassed { earlier, .. } => Some(earlier.job),
            OwnerCheckRun::Ended { job, .. } | OwnerCheckRun::Running { job, .. } => Some(*job),
            OwnerCheckRun::WaitingForRoom { .. } => None,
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
    check: &'a RunCheck,
    offered: usize,
    budget: Budget,
}

impl OwnerScope {
    pub fn check_names(&self) -> Vec<&str> {
        self.may_run
            .iter()
            .map(|check| check.run.name.as_str())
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
            .map(|check| &check.run)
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

    pub(crate) fn runs_so_far(
        &self,
        jobs: &mut Jobs<'_>,
        now: Timestamp,
        offered: usize,
        check: &RunCheck,
        checks: &OwnerChecks,
    ) -> Result<RunsSoFar, Error> {
        Ok(RunsSoFar {
            earlier: self.earlier_runs(jobs, now, offered, &Run::from(check))?,
            unreported: checks.unreported_run_of(offered),
        })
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
        let now = runner.clock.now();
        let so_far = self.runs_so_far(&mut runner.jobs(), now, asked.offered, check, checks)?;
        if restart {
            if let Some(job) = so_far.earlier.live {
                let now = runner.clock.now();
                runner.jobs().stop(job, SESSION_ACTOR, RESTARTED, now)?;
            }
            for job in [so_far.earlier.live, so_far.unreported]
                .into_iter()
                .flatten()
            {
                checks.stopped_before_its_end(job);
                unanswered.ran.remove(&job);
            }
        } else if let Some(job) = so_far.to_hear() {
            return self.follow_check(runner, asked, job, checks, unanswered);
        }
        let started_on = self.checkout_tree(asked.offered);
        if let Some(tree) = &started_on {
            if restart {
                checks.set_pass_aside(runner.store, check, tree)?;
            } else if let OnTheseFiles::Passed(earlier) =
                checks.verdict_on(runner.store, check, tree)?
            {
                return Ok(OwnerCheckRun::AlreadyPassed {
                    check: check.name.clone(),
                    earlier,
                });
            }
        }
        let nth = so_far.earlier.last_run + 1;
        match self.begin(runner, asked.offered, &run, nth, asked.budget)? {
            Ok(job) => {
                checks.unreported.insert(
                    job.id,
                    Unreported {
                        offered: asked.offered,
                        started_on,
                    },
                );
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
                checks.unreported.entry(id).or_insert(Unreported {
                    offered: asked.offered,
                    started_on: None,
                });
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
        unanswered.ran.remove(&id);
        let started_on = checks
            .unreported
            .remove(&id)
            .and_then(|run| run.started_on)
            .map(|tree| RanOn::of(check, &tree));
        let heard = |passed| EarlierVerdict {
            passed,
            run: EarlierRun {
                job: id,
                at: job.ended_at.unwrap_or_else(|| runner.clock.now()),
                output: ran.output.clone(),
            },
        };
        let ended_on = started_on.as_ref().map(|on| on.tree.clone());
        let reuse = match (&judged, started_on) {
            (Judged::Pass, Some(on)) => Some(match self.checkout_tree(asked.offered) {
                Some(tree) if on.tree == tree => {
                    checks.verdicts.insert(on, heard(true));
                    PassReuse::WhileFilesStay
                }
                Some(_) => PassReuse::FilesChanged,
                None => PassReuse::FilesUnknown,
            }),
            (Judged::Pass, None) => Some(PassReuse::FilesUnknown),
            (Judged::Fail { .. }, Some(on)) => {
                checks.verdicts.insert(on, heard(false));
                None
            }
            (Judged::Fail { .. }, None) | (Judged::NoVerdict { .. }, _) => None,
        };
        if let Some(tree) = ended_on {
            checks.ended.insert(
                id,
                EndedOn {
                    tree,
                    files_stayed: reuse == Some(PassReuse::WhileFilesStay),
                },
            );
        }
        Ok(OwnerCheckRun::Ended {
            check: check.name.clone(),
            job: id,
            judged,
            ran: SignedDuration::from_millis(ran.ms),
            output: ran.output,
            output_tail,
            reuse,
        })
    }

    fn checkout_tree(&self, offered: usize) -> Option<String> {
        match tree_as_it_stands(&self.checkout, &format!("{}-{offered}", self.server)) {
            Ok(tree) => Some(tree),
            Err(error) => {
                tracing::warn!(
                    name: "check.checkout_tree_unread",
                    owner_session = self.server,
                    checkout = %self.checkout.display(),
                    why = %error,
                    "check.checkout_tree_unread"
                );
                None
            }
        }
    }
}
