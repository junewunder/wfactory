use std::path::PathBuf;

use jobs::{JobId, load_job};

use super::{OwnerCheckRun, RanOn};
use crate::Error;
use crate::files_copy::FilesCopy;
use crate::needed_checks::{called_for_in_words, files_that_differ};
use crate::owner::OwnerScope;
use crate::tools::CheckRunner;
use crate::what_failed::failures_so_far;

pub(super) const FILES_CHANGED: &str =
    "the files changed since it started, and the check is run on them as they stand";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFiles(Vec<String>);

impl ChangedFiles {
    pub fn names(&self) -> &[String] {
        &self.0
    }

    fn in_words(&self) -> String {
        match self.0.as_slice() {
            [] => String::from("git cannot name the files"),
            names => called_for_in_words(names),
        }
    }

    pub(crate) fn note(&self) -> String {
        format!(
            "Changed since it started, so not covered by this verdict: {}.",
            self.in_words()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Became {
    Stopped,
    LeftToOthers,
    GoesOn,
    GoesOnOnItsCopy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOnEarlierFiles {
    pub job: JobId,
    pub changed: ChangedFiles,
    pub became: Became,
    pub failures: Option<String>,
    pub output: PathBuf,
}

impl RunOnEarlierFiles {
    pub fn in_words(&self) -> String {
        match &self.failures {
            Some(failures) => format!(
                "{} It already shows a failure, which may still hold for the files as they stand. Its output is in {}.\n{failures}",
                self.became_in_words(),
                self.output.display()
            ),
            None => self.became_in_words(),
        }
    }

    fn after_its_failure_was_told(&self) -> String {
        format!(
            "{} The failure it shows may still hold for the files as they stand.",
            self.became_in_words()
        )
    }

    fn became_in_words(&self) -> String {
        let (job, changed) = (self.job, self.changed.in_words());
        match self.became {
            Became::Stopped => format!(
                "Job {job}, the run of this check that was still going, was stopped and the check asked for on the files as they stand, since these changed after it started: {changed}."
            ),
            Became::LeftToOthers => format!(
                "Job {job}, the run of this check that was still going, is left to another session that waits for it and the check asked for on the files as they stand, since these changed after it started: {changed}."
            ),
            Became::GoesOn => format!(
                "Job {job} runs on earlier files, and its verdict will not cover these, which changed after it started: {changed}. Call run_check with restart false to keep waiting for it all the same; without restart, the call runs the check on the files as they stand instead."
            ),
            Became::GoesOnOnItsCopy => format!(
                "Job {job} runs on a copy of the files as they were when the check was asked for, and its verdict will be about those. These changed since: {changed}. Call run_check again to hear it, or with restart true to stop it and run the check on the files as they stand."
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerCheckAnswer {
    pub run: OwnerCheckRun,
    pub on_earlier_files: Option<RunOnEarlierFiles>,
}

impl OwnerCheckAnswer {
    pub fn in_words(&self) -> String {
        let run = self.run.in_words();
        match &self.on_earlier_files {
            Some(earlier) => {
                let its_failure_was_told =
                    self.run.failed_so_far().is_some() && self.run.job() == Some(earlier.job);
                let earlier = match its_failure_was_told {
                    true => earlier.after_its_failure_was_told(),
                    false => earlier.in_words(),
                };
                format!("{}\n\n{earlier}", run.trim_end())
            }
            None => run,
        }
    }
}

impl OwnerScope {
    pub(super) fn changed_between(
        &self,
        started_on: Option<&str>,
        now: Option<&str>,
    ) -> Option<ChangedFiles> {
        let (started_on, now) = started_on.zip(now)?;
        if started_on == now {
            return None;
        }
        let named = files_that_differ(&self.checkout, started_on, now).unwrap_or_else(|error| {
            tracing::warn!(
                name: "check.changed_files_unread",
                owner_session = self.server,
                why = %error,
                "check.changed_files_unread"
            );
            None
        });
        Some(ChangedFiles(
            named.unwrap_or_default().into_iter().collect(),
        ))
    }

    pub(super) fn on_earlier_files(
        &self,
        runner: &CheckRunner<'_>,
        job: JobId,
    ) -> Result<Option<RunOnEarlierFiles>, Error> {
        let started_on = RanOn::kept(runner.store, job)?.started_on;
        let now = started_on
            .is_some()
            .then(|| self.tree_of(&self.checkout))
            .flatten();
        let Some(changed) = self.changed_between(started_on.as_deref(), now.as_deref()) else {
            return Ok(None);
        };
        let found = load_job(runner.store.sql()?, job)?;
        let became = match FilesCopy::of_the_check_run_as(&found) {
            Some(_) => Became::GoesOnOnItsCopy,
            None => Became::GoesOn,
        };
        let output = found.spec.output;
        Ok(Some(RunOnEarlierFiles {
            job,
            changed,
            became,
            failures: failures_so_far(&output)?,
            output,
        }))
    }
}
