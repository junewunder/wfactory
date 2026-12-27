use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs, load_job};
use machines::Machine;
use store::Store;

use crate::check::Globs;
use crate::command::Run;
use crate::files_here::{files_as_they_stand, git_tree_of};
use crate::finished_check::FinishedCheck;
use crate::git::Git;
use crate::needed_checks::{OperatorCheck, changed_files};
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::session::shell_join;
use crate::session_jobs::JobStart;
use crate::tools::{Budget, CheckRunner, Unanswered, unless_begun_meanwhile};
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFix {
    pub run: Run,
    files: Option<Globs>,
}

impl From<Run> for CheckFix {
    fn from(run: Run) -> CheckFix {
        CheckFix { run, files: None }
    }
}

impl CheckFix {
    pub fn on_changed_files(
        self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<CheckFix, Error> {
        let files = Globs::new(patterns, |pattern, why| Error::BadFixPattern {
            fix: self.run.name.clone(),
            pattern,
            why,
        })?;
        Ok(CheckFix {
            files: Some(files),
            ..self
        })
    }

    pub fn takes_files(&self) -> bool {
        self.files.is_some()
    }

    fn takes(&self, path: &str) -> bool {
        self.files
            .as_ref()
            .is_some_and(|files| files.patterns().is_empty() || files.matches(path))
    }

    pub fn runs_in_words(&self) -> String {
        let on = match self.takes_files() {
            true => {
                "with the files this change touches as its last arguments, those the check covers and the fix takes"
            }
            false => "as it is, on whatever files it finds",
        };
        format!("`{}` {on}", shell_join(&self.run.command))
    }

    pub(crate) fn offered_in_words(&self) -> String {
        format!(
            "It has a fix, which has not been started: start_job with name {} runs {}.",
            self.run.name,
            self.runs_in_words()
        )
    }
}

pub(crate) fn note(finished: &FinishedCheck) -> Option<String> {
    finished.fix.as_deref().map(CheckFix::offered_in_words)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedByFix(Result<Vec<String>, String>);

impl ChangedByFix {
    pub fn in_words(&self) -> String {
        match &self.0 {
            Ok(files) if files.is_empty() => {
                String::from("No file has changed since this fix started.")
            }
            Ok(files) => {
                let listed: String = files.iter().map(|file| format!("\n- {file}")).collect();
                format!(
                    "Files changed since this fix started, by it or by an edit made meanwhile:{listed}\nRun the check again to see whether it passes now."
                )
            }
            Err(why) => format!("Which files this fix changed could not be read: {why}"),
        }
    }
}

fn is_a_file_of_its_own(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_file())
}

fn read_as_a_file(path: &str) -> String {
    format!("./{path}")
}

impl OwnerScope {
    pub fn fixes(&self) -> impl Iterator<Item = &CheckFix> {
        self.may_run.iter().filter_map(OperatorCheck::fix)
    }

    pub fn has_the_fix(&self, name: &str) -> bool {
        self.fixes().any(|fix| fix.run.name == name)
    }

    pub(crate) fn fix_started_as(
        &self,
        tag: &OwnerJobTag,
        command: &[String],
    ) -> Option<(usize, Run)> {
        let at = |index: usize| {
            let fix = self.may_run.get(index)?.fix()?;
            command
                .starts_with(&fix.run.command)
                .then(|| (self.offer_of_fix(index), fix.run.clone()))
        };
        let (offered, run) = tag
            .offered
            .checked_sub(self.offer_of_fix(0))
            .and_then(at)
            .or_else(|| (0..self.may_run.len()).find_map(at))?;
        let command = command.to_vec();
        Some((offered, Run { command, ..run }))
    }

    pub fn start_fix(
        &self,
        runner: &mut CheckRunner<'_>,
        repo: &Repo,
        name: &str,
        wait_for_room: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let budget = Budget::start(runner.clock, wait_for_room);
        unless_begun_meanwhile(|| self.start_or_find_fix(runner, repo, name, budget, unanswered))
    }

    fn start_or_find_fix(
        &self,
        runner: &mut CheckRunner<'_>,
        repo: &Repo,
        name: &str,
        budget: Budget,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, Error> {
        let fixes = |check: &OperatorCheck| check.fix().is_some_and(|fix| fix.run.name == name);
        let found = self.may_run.iter().position(fixes);
        let Some((index, check, fix)) = found.and_then(|index| {
            let check = &self.may_run[index];
            Some((index, check, check.fix()?))
        }) else {
            return Err(Error::NotMayStart {
                name: name.to_owned(),
                names: self.names_to_start().join(", "),
            });
        };
        let span = tracing::info_span!("start_job", owner_session = self.server, job_name = name);
        let _entered = span.enter();
        let offered = self.offer_of_fix(index);
        let now = runner.clock.now();
        let earlier = self.earlier_runs((runner.store, runner.os), now, offered, &fix.run)?;
        if let Some(job) = earlier.live {
            let job = load_job(runner.store.sql()?, job)?;
            return JobStart::of_running(runner, fix.run.name.clone(), &job, unanswered);
        }
        let (run, started_on) = if fix.takes_files() {
            let change = self.change_here(repo)?;
            let given: Vec<String> = change
                .calling_for(|path| check.is_called_for_by(path) && fix.takes(path))
                .into_iter()
                .filter(|path| is_a_file_of_its_own(&self.checkout.join(path)))
                .map(|path| read_as_a_file(&path))
                .collect();
            if given.is_empty() {
                return Err(Error::NoFileToFix {
                    fix: name.to_owned(),
                    check: check.name_to_ask_for(),
                });
            }
            let command = [fix.run.command.clone(), given].concat();
            let run = Run {
                command,
                ..fix.run.clone()
            };
            (run, change.files)
        } else {
            let files = files_as_they_stand(&self.checkout, &self.server)?;
            (fix.run.clone(), files)
        };
        let launched = self.begin_fix(
            runner,
            (offered, earlier.last_run + 1),
            &run,
            git_tree_of(&started_on),
            budget,
        )?;
        JobStart::of_launch(runner, run.name, launched)
    }

    pub fn changed_by_fix(
        &self,
        store: &mut Store,
        os: &dyn os::Os,
        id: JobId,
        now: Timestamp,
    ) -> Result<Option<ChangedByFix>, Error> {
        if !Jobs::new(store, os).observe(id, now)?.state.is_final() {
            return Ok(None);
        }
        let job = load_job(store.sql()?, id)?;
        let tag = job.tag.as_deref().and_then(OwnerJobTag::parse);
        let Some(started_on) = tag.and_then(|tag| tag.fixes) else {
            return Ok(None);
        };
        let dir = &job.spec.dir;
        let changed = files_as_they_stand(dir, &self.server).and_then(|files| {
            let git = Git::limited_to(DEFAULT_GIT_LIMIT);
            changed_files(&git, dir, &started_on, git_tree_of(&files))
        });
        Ok(Some(ChangedByFix(
            changed.map_err(|error| error.to_string()),
        )))
    }
}
