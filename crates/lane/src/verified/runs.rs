use std::collections::BTreeSet;

use jiff::Timestamp;
use jobs::{Job, JobId, Jobs, load_job};
use tracker::{CheckVerdict, RunOnTree, Tracker};

use super::{AskedAbout, KeptRun, RanTo};
use crate::already_passed::session_runs;
use crate::check::{Judged, RunCheck, verdict_of};
use crate::git::Git;
use crate::needed_checks::changed_files;
use crate::owner::OwnerJobTag;
use crate::tools::ended_job;
use crate::{DEFAULT_GIT_LIMIT, Error};

pub(super) enum RanOnFiles {
    These,
    Earlier { tree: String },
    Unknown,
}

pub(super) struct PastRun {
    pub(super) on: RanOnFiles,
    pub(super) files_stayed: bool,
    pub(super) ran: RanTo,
    pub(super) at: Timestamp,
    pub(super) job: Option<JobId>,
    pub(super) failures: Vec<String>,
}

pub(super) enum LastRun {
    Ended(PastRun),
    NotEnded(JobId),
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

fn of_step(run: RunOnTree) -> (String, PastRun) {
    let why = run
        .why
        .unwrap_or_else(|| String::from("the record gives no reason"));
    let ran = match run.verdict {
        Some(CheckVerdict::Pass) => RanTo::Passed,
        Some(CheckVerdict::Fail) => RanTo::Failed { why },
        None => RanTo::NoVerdict { why },
    };
    let past = PastRun {
        on: RanOnFiles::Unknown,
        files_stayed: true,
        ran,
        at: run.at,
        job: run.job.map(JobId),
        failures: run.failures,
    };
    (run.tree, past)
}

impl AskedAbout<'_> {
    fn judged(&self, job: &Job, check: &RunCheck) -> Result<RanTo, Error> {
        let (ending, stopped_past_limit) = ended_job(job, self.store)?;
        Ok(verdict_of(&ending, stopped_past_limit, check.time_limit).into())
    }

    pub(super) fn job_of(&self, job: JobId, check: &RunCheck) -> Result<(Job, RanTo), Error> {
        let job = load_job(self.store.sql()?, job)?;
        let ran = self.judged(&job, check)?;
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

    pub(super) fn files_changed_since(&self, tree: &str) -> Result<Option<usize>, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let kept = git.ran(
            self.checkout,
            &["cat-file", "-e", &format!("{tree}^{{tree}}")],
        )?;
        if kept.code != Some(0) {
            return Ok(None);
        }
        Ok(Some(
            changed_files(&git, self.checkout, tree, self.tree)?.len(),
        ))
    }

    pub(super) fn last_run(
        &mut self,
        check: &RunCheck,
        behind: &BTreeSet<String>,
    ) -> Result<Option<LastRun>, Error> {
        let here = self.tree;
        let bears_on_this = |tree: &str| tree == here || behind.contains(tree);
        let on = |tree: String| {
            if tree == here {
                RanOnFiles::These
            } else {
                RanOnFiles::Earlier { tree }
            }
        };
        let mut runs: Vec<PastRun> = Tracker::new(self.store)
            .runs_on_trees(&check.name, &check.command)?
            .into_iter()
            .map(of_step)
            .filter(|(tree, _)| bears_on_this(tree))
            .map(|(tree, run)| PastRun {
                on: on(tree),
                ..run
            })
            .collect();
        for run in session_runs(self.store, check, bears_on_this)? {
            runs.push(PastRun {
                files_stayed: run.passed_on_its_files,
                on: on(run.started_on),
                ran: run.judged.into(),
                at: run.at,
                job: Some(run.job),
                failures: Vec::new(),
            });
        }
        let mut not_ended = None;
        for job in Jobs::new(self.store, self.os).tagged_from(OwnerJobTag::PREFIX)? {
            let of_a_session = job.tag.as_deref().and_then(OwnerJobTag::parse).is_some();
            if !of_a_session || job.spec.dir != self.checkout || job.spec.command != check.command {
                continue;
            }
            let Some(at) = job.ended_at else {
                not_ended = Some((job.launched_at, job.id)).max(not_ended);
                continue;
            };
            let ended_on = self.known.ended_on(job.id);
            runs.push(PastRun {
                files_stayed: ended_on.is_some_and(|ended| ended.files_stayed),
                on: ended_on.map_or(RanOnFiles::Unknown, |ended| on(ended.tree.clone())),
                ran: self.judged(&job, check)?,
                at,
                job: Some(job.id),
                failures: Vec::new(),
            });
        }
        let ended = runs
            .into_iter()
            .max_by_key(|run| (matches!(run.on, RanOnFiles::These), run.at));
        Ok(match (not_ended, ended) {
            (Some((launched_at, job)), ended)
                if ended.as_ref().is_none_or(|ended| ended.at <= launched_at) =>
            {
                Some(LastRun::NotEnded(job))
            }
            (_, ended) => ended.map(LastRun::Ended),
        })
    }
}
