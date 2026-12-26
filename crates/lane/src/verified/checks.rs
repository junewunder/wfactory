use std::collections::BTreeSet;

use jiff::SignedDuration;

use super::runs::{LastRun, PastRun, RanOnFiles};
use super::{
    AskedAbout, CheckedLine, FailedLine, KeptRun, NotCheckedLine, NotCheckedSince, RanTo,
    VerifiedLine,
};
use crate::Error;
use crate::check::RunCheck;
use crate::needed_checks::OnTheseFiles;
use crate::owner_check::EarlierRun;
use crate::wait::run_ms;

pub(super) fn lines(about: &mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error> {
    let needed = about.needed;
    let scope = about.scope;
    let mut behind: Option<BTreeSet<String>> = None;
    let mut lines = Vec::new();
    for needed in &needed.checks {
        let Some(check) = scope
            .may_run
            .iter()
            .map(|check| &check.run)
            .find(|check| check.name == needed.check)
        else {
            continue;
        };
        let not_checked = |reason| {
            VerifiedLine::NotChecked(NotCheckedLine {
                what: check.name.clone(),
                reason,
            })
        };
        lines.push(match &needed.on_these_files {
            OnTheseFiles::Passed(run) => about.passed(check, run)?,
            OnTheseFiles::Failed(run) => about.failed(check, run)?,
            OnTheseFiles::PassSetAside(run) => not_checked(NotCheckedSince::PassSetAside {
                at: run.at,
                run: Some(kept(run)),
                later: about.settled_nothing_since(check, run)?,
            }),
            OnTheseFiles::NotHeardYet { job, started_on } => {
                not_checked(NotCheckedSince::NotHeardYet {
                    job: *job,
                    started_on: *started_on,
                })
            }
            OnTheseFiles::NeverRan => {
                let behind = match &mut behind {
                    Some(behind) => behind,
                    unread => unread.insert(about.trees_behind()?),
                };
                match about.last_run(check, behind)? {
                    None => not_checked(NotCheckedSince::NeverRan),
                    Some(LastRun::NotEnded(run)) => not_checked(NotCheckedSince::NotHeardYet {
                        job: run.job,
                        started_on: run.started_on,
                    }),
                    Some(LastRun::Ended(run)) => about.ran_before(check, run)?,
                }
            }
        });
    }
    Ok(lines)
}

fn kept(run: &EarlierRun) -> KeptRun {
    KeptRun {
        job: run.job,
        output: run.output.clone(),
    }
}

impl AskedAbout<'_> {
    fn passed(&self, check: &RunCheck, run: &EarlierRun) -> Result<VerifiedLine, Error> {
        let (job, _) = self.job_of(run.job, check)?;
        Ok(VerifiedLine::Checked(CheckedLine {
            what: check.name.clone(),
            at: run.at,
            took: Some(SignedDuration::from_millis(run_ms(&job))),
            run: Some(kept(run)),
            seen: None,
        }))
    }

    fn failed(&mut self, check: &RunCheck, run: &EarlierRun) -> Result<VerifiedLine, Error> {
        let (job, ran) = self.job_of(run.job, check)?;
        Ok(VerifiedLine::Failed(FailedLine {
            what: check.name.clone(),
            at: run.at,
            took: Some(SignedDuration::from_millis(run_ms(&job))),
            why: match ran {
                RanTo::Failed { why } | RanTo::NoVerdict { why } => why,
                RanTo::Passed => String::from("the record of the check says so"),
            },
            failures: self.failures_named(check, run.job)?,
            run: Some(kept(run)),
        }))
    }

    fn ran_before(&self, check: &RunCheck, past: PastRun) -> Result<VerifiedLine, Error> {
        let what = check.name.clone();
        let run = self.kept(past.job)?;
        let at = past.at;
        let reason = match (past.on, past.ran) {
            (
                RanOnFiles::These | RanOnFiles::Earlier { .. } | RanOnFiles::Elsewhere { .. },
                RanTo::Passed,
            ) if !past.files_stayed => NotCheckedSince::PassedWhileFilesChanged { at, run },
            (RanOnFiles::These, RanTo::Passed) => {
                return Ok(VerifiedLine::Checked(CheckedLine {
                    what,
                    at,
                    took: None,
                    run,
                    seen: None,
                }));
            }
            (RanOnFiles::These, RanTo::Failed { why }) => {
                return Ok(VerifiedLine::Failed(FailedLine {
                    what,
                    at,
                    took: None,
                    why,
                    failures: past.failures,
                    run,
                }));
            }
            (RanOnFiles::These, RanTo::NoVerdict { why }) => {
                NotCheckedSince::NoVerdict { why, at, run }
            }
            (RanOnFiles::Earlier { files }, ran) => NotCheckedSince::RanOnEarlierFiles {
                ran,
                at,
                files_changed_since: self.files_changed_since(&files)?,
                run,
            },
            (RanOnFiles::Elsewhere { files }, ran) => NotCheckedSince::RanOnFilesFromElsewhere {
                ran,
                at,
                files_that_differ: self.files_changed_since(&files)?,
                run,
            },
            (RanOnFiles::Unknown, ran) => NotCheckedSince::RanOnUnknownFiles { ran, at, run },
        };
        Ok(VerifiedLine::NotChecked(NotCheckedLine { what, reason }))
    }
}
