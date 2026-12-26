use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use jobs::{Job, JobId, Jobs, load_job};
use tracker::{CheckVerdict, RunOnTree, Tracker};

use super::{AskedAbout, KeptRun, RanTo, SettledNothing};
use crate::already_passed::unit_session_runs;
use crate::check::{Judged, RunCheck, verdict_of};
use crate::files_here::{commit_files_checked_out_as, git_tree_of, hold_submodules, submodules_of};
use crate::finished_check::Reuse;
use crate::git::Git;
use crate::needed_checks::{FilesOfRun, changed_files};
use crate::owner::OwnerJobTag;
use crate::owner_check::{EarlierRun, RanOn, files_of};
use crate::tests_ran::{NO_TEST_RAN, OUTPUT_GONE_AND_NO_PASS_KEPT, TestsRan};
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, Error};

const PASSED_WHILE_FILES_CHANGED: &str =
    "passed, but the files changed while it ran, or could not be read when it ended";

pub(super) enum RanOnFiles {
    These,
    Earlier { files: String },
    Unknown,
    Elsewhere { files: String },
}

impl RanOnFiles {
    fn nearness(&self) -> u8 {
        match self {
            RanOnFiles::These => 2,
            RanOnFiles::Earlier { .. } | RanOnFiles::Unknown => 1,
            RanOnFiles::Elsewhere { .. } => 0,
        }
    }
}

pub(super) struct PastRun {
    pub(super) on: RanOnFiles,
    pub(super) files_stayed: bool,
    pub(super) ran: RanTo,
    pub(super) at: Timestamp,
    pub(super) job: Option<JobId>,
    pub(super) failures: Vec<String>,
}

pub(super) struct NotEnded {
    launched_at: Timestamp,
    pub(super) job: JobId,
    pub(super) started_on: FilesOfRun,
}

pub(super) enum LastRun {
    Ended(PastRun),
    NotEnded(NotEnded),
}

impl From<Judged> for RanTo {
    fn from(judged: Judged) -> RanTo {
        match judged {
            Judged::Pass => RanTo::Passed,
            Judged::Fail { why, .. } => RanTo::Failed { why },
            Judged::NoVerdict { why } => RanTo::NoVerdict { why },
        }
    }
}

fn of_step(run: RunOnTree, on: RanOnFiles) -> PastRun {
    let why = run
        .why
        .unwrap_or_else(|| String::from("the record gives no reason"));
    let ran = match run.verdict {
        Some(CheckVerdict::Pass) => RanTo::Passed,
        Some(CheckVerdict::Fail) => RanTo::Failed { why },
        None => RanTo::NoVerdict { why },
    };
    PastRun {
        on,
        files_stayed: true,
        ran,
        at: run.at,
        job: run.job.map(JobId),
        failures: run.failures,
    }
}

impl AskedAbout<'_> {
    fn judged(&self, job: &Job, check: &RunCheck) -> Result<(RanTo, TestsRan), Error> {
        let (ending, stopped_past_limit) = ended_job(job, self.store)?;
        let judged = verdict_of(&ending, stopped_past_limit, check.time_limit);
        let (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
        Ok((judged.into(), tests_ran))
    }

    pub(super) fn job_of(&self, job: JobId, check: &RunCheck) -> Result<(Job, RanTo), Error> {
        let job = load_job(self.store.sql()?, job)?;
        let (ran, _) = self.judged(&job, check)?;
        Ok((job, ran))
    }

    pub(super) fn kept(&self, job: Option<JobId>) -> Result<Option<KeptRun>, Error> {
        let Some(job) = job else {
            return Ok(None);
        };
        Ok(Some(KeptRun {
            job,
            output: load_job(self.store.sql()?, job)?.spec.output,
        }))
    }

    pub(super) fn failures_named(
        &mut self,
        check: &RunCheck,
        job: JobId,
    ) -> Result<Vec<String>, Error> {
        let runs = Tracker::new(self.store).runs_on_trees(&check.name, &check.command)?;
        Ok(runs
            .into_iter()
            .find(|run| run.job == Some(job.0))
            .map(|run| run.failures)
            .unwrap_or_default())
    }

    pub(super) fn trees_behind(&self) -> Result<BTreeSet<String>, Error> {
        let listed = Git::limited_to(DEFAULT_GIT_LIMIT).run(
            self.checkout,
            &["rev-list", "--no-commit-header", "--format=%T", "HEAD"],
        )?;
        Ok(listed.lines().map(String::from).collect())
    }

    pub(super) fn files_changed_since(&self, files: &str) -> Result<Option<usize>, Error> {
        let tree = git_tree_of(files);
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let kept = git.ran(
            self.checkout,
            &["cat-file", "-e", &format!("{tree}^{{tree}}")],
        )?;
        if kept.code != Some(0) {
            return Ok(None);
        }
        Ok(Some(
            changed_files(&git, self.checkout, tree, self.tree)?
                .into_iter()
                .chain(
                    submodules_of(files)
                        .not_checked_out
                        .symmetric_difference(&submodules_of(self.files).not_checked_out)
                        .cloned(),
                )
                .collect::<BTreeSet<String>>()
                .len(),
        ))
    }

    fn on(&self, files: String, behind: &BTreeSet<String>, ran_in: Option<&Path>) -> RanOnFiles {
        if files == self.files {
            RanOnFiles::These
        } else if behind.contains(git_tree_of(&files))
            || ran_in.is_some_and(|dir| self.is_this_checkout(dir))
        {
            RanOnFiles::Earlier { files }
        } else {
            RanOnFiles::Elsewhere { files }
        }
    }

    fn is_this_checkout(&self, dir: &Path) -> bool {
        dir == self.checkout
            || dir
                .canonicalize()
                .is_ok_and(|dir| self.checkout.canonicalize().is_ok_and(|here| here == dir))
    }

    fn runs_of(
        &mut self,
        check: &RunCheck,
        behind: &BTreeSet<String>,
    ) -> Result<(Vec<PastRun>, Option<NotEnded>), Error> {
        let mut runs = Vec::new();
        let mut not_ended = Vec::new();
        let newest_first = Tracker::new(self.store).runs_on_trees(&check.name, &check.command)?;
        for run in newest_first.into_iter().rev() {
            let ran_in = match run.job {
                Some(job) => Some(load_job(self.store.sql()?, JobId(job))?.spec.dir),
                None => None,
            };
            let on = match &run.files {
                None if run.tree == self.tree && hold_submodules(self.files) => RanOnFiles::Unknown,
                None => {
                    let files = commit_files_checked_out_as(&run.tree, self.files)?;
                    self.on(files, behind, ran_in.as_deref())
                }
                Some(files) => self.on(files.clone(), behind, ran_in.as_deref()),
            };
            runs.push(of_step(run, on));
        }
        for run in unit_session_runs(self.store, check)? {
            let on = self.on(run.started_on, behind, Some(&run.job.spec.dir));
            let Some((at, judged)) = run.ended else {
                let started_on = match on {
                    RanOnFiles::These => FilesOfRun::AsTheyStand,
                    RanOnFiles::Earlier { .. } => FilesOfRun::ChangedSince,
                    RanOnFiles::Unknown | RanOnFiles::Elsewhere { .. } => continue,
                };
                not_ended.push(NotEnded {
                    launched_at: run.job.launched_at,
                    job: run.job.id,
                    started_on,
                });
                continue;
            };
            runs.push(PastRun {
                files_stayed: run.passed_on_its_files,
                on,
                ran: judged.into(),
                at,
                job: Some(run.job.id),
                failures: Vec::new(),
            });
        }
        for job in Jobs::new(self.store, self.os).tagged_from(OwnerJobTag::PREFIX)? {
            let of_a_session = job.tag.as_deref().and_then(OwnerJobTag::parse).is_some();
            if !of_a_session
                || job.spec.command != check.command
                || !self.is_this_checkout(&job.spec.dir)
            {
                continue;
            }
            let Some(at) = job.ended_at else {
                not_ended.push(NotEnded {
                    launched_at: job.launched_at,
                    job: job.id,
                    started_on: files_of(self.store, job.id, self.files)?,
                });
                continue;
            };
            let ran_on = RanOn::kept(self.store, job.id)?;
            let ran = match self.judged(&job, check)? {
                (RanTo::Passed, _) if ran_on.gave_no_verdict => RanTo::NoVerdict {
                    why: String::from(NO_TEST_RAN),
                },
                (_, TestsRan::NoLongerKnown) if !ran_on.passed => RanTo::NoVerdict {
                    why: String::from(OUTPUT_GONE_AND_NO_PASS_KEPT),
                },
                (ran, _) => ran,
            };
            runs.push(PastRun {
                files_stayed: matches!(
                    ran_on.reuse(),
                    Reuse::WhileFilesStay | Reuse::ByNoGateWithSubmodulesEdited
                ),
                on: ran_on.started_on.map_or(RanOnFiles::Unknown, |files| {
                    self.on(files, behind, Some(&job.spec.dir))
                }),
                ran,
                at,
                job: Some(job.id),
                failures: Vec::new(),
            });
        }
        let not_ended = not_ended
            .into_iter()
            .max_by_key(|run| (run.launched_at, run.job));
        Ok((runs, not_ended))
    }

    pub(super) fn last_run(
        &mut self,
        check: &RunCheck,
        behind: &BTreeSet<String>,
    ) -> Result<Option<LastRun>, Error> {
        let (runs, not_ended) = self.runs_of(check, behind)?;
        let ended = runs
            .into_iter()
            .max_by_key(|run| (run.on.nearness(), run.at));
        Ok(match (not_ended, ended) {
            (Some(not_ended), ended)
                if ended.as_ref().is_none_or(|ended| {
                    matches!(ended.on, RanOnFiles::Elsewhere { .. })
                        || ended.at <= not_ended.launched_at
                }) =>
            {
                Some(LastRun::NotEnded(not_ended))
            }
            (_, ended) => ended.map(LastRun::Ended),
        })
    }

    pub(super) fn settled_nothing_since(
        &mut self,
        check: &RunCheck,
        pass: &EarlierRun,
    ) -> Result<Option<SettledNothing>, Error> {
        let (runs, _) = self.runs_of(check, &BTreeSet::new())?;
        let latest = runs
            .into_iter()
            .filter(|run| {
                matches!(run.on, RanOnFiles::These) && (run.at, run.job) > (pass.at, Some(pass.job))
            })
            .max_by_key(|run| (run.at, run.job));
        let Some(latest) = latest else {
            return Ok(None);
        };
        let why = match latest.ran {
            RanTo::NoVerdict { why } => why,
            RanTo::Passed if !latest.files_stayed => String::from(PASSED_WHILE_FILES_CHANGED),
            RanTo::Passed | RanTo::Failed { .. } => return Ok(None),
        };
        Ok(Some(SettledNothing {
            why,
            at: latest.at,
            run: self.kept(latest.job)?,
        }))
    }
}
