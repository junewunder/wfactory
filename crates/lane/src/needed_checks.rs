use std::path::Path;

use jiff::Timestamp;
use jobs::{JobId, Jobs};
use os::Os;
use serde::Serialize;
use store::Store;

use crate::already_passed::OnFiles;
use crate::check::{Globs, RunCheck};
use crate::check_by_eye::NeededByEye;
use crate::files_here::{files_as_they_stand, git_tree_of};
use crate::git::Git;
use crate::owner::OwnerScope;
use crate::owner_check::{CheckTarget, EarlierRun, OwnerChecks, files_of, on_record};
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

pub const PATHS_NAMED_PER_CHECK: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerCheck {
    pub run: RunCheck,
    covers: Option<Globs>,
    target: Option<CheckTarget>,
}

impl From<RunCheck> for OwnerCheck {
    fn from(run: RunCheck) -> OwnerCheck {
        OwnerCheck {
            run,
            covers: None,
            target: None,
        }
    }
}

impl OwnerCheck {
    pub fn covers(
        self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<OwnerCheck, Error> {
        let check = &self.run.name;
        let covers = Globs::new(patterns, |pattern, why| Error::BadCoveredPattern {
            check: check.clone(),
            pattern,
            why,
        })?;
        Ok(OwnerCheck {
            covers: Some(covers).filter(|covers| !covers.patterns().is_empty()),
            ..self
        })
    }

    pub fn on_a_target(self, target: CheckTarget) -> OwnerCheck {
        OwnerCheck {
            target: Some(target),
            ..self
        }
    }

    pub fn target(&self) -> Option<&CheckTarget> {
        self.target.as_ref()
    }

    pub fn covered_patterns(&self) -> Option<&[String]> {
        self.covers.as_ref().map(Globs::patterns)
    }

    fn is_called_for_by(&self, path: &str) -> bool {
        self.covers
            .as_ref()
            .is_none_or(|covers| covers.matches(path))
    }

    fn called_for_by(&self, changed: &[String]) -> Vec<String> {
        changed
            .iter()
            .filter(|path| self.is_called_for_by(path))
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesOfRun {
    AsTheyStand,
    ChangedSince,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum OnTheseFiles {
    Passed(EarlierRun),
    PassSetAside(EarlierRun),
    Failed(EarlierRun),
    NotHeardYet { job: JobId, started_on: FilesOfRun },
    NeverRan,
}

impl OnTheseFiles {
    fn in_words(&self) -> String {
        let named = |run: &EarlierRun| {
            format!(
                "on these files, as job {} at {}. Its full output is in {}.",
                run.job,
                run.at,
                run.output.display()
            )
        };
        match self {
            OnTheseFiles::Passed(run) => format!("passed {}", named(run)),
            OnTheseFiles::PassSetAside(run) => format!(
                "passed {} This session set that pass aside with restart, and no verdict has come since: call run_check to run it again.",
                named(run)
            ),
            OnTheseFiles::Failed(run) => format!("failed {}", named(run)),
            OnTheseFiles::NotHeardYet { job, started_on } => {
                let started =
                    format!("started as job {job}, whose verdict this session has not read yet:");
                match started_on {
                    FilesOfRun::AsTheyStand => format!("{started} call run_check to hear it."),
                    FilesOfRun::ChangedSince => format!(
                        "{started} it started on other files than these. Call run_check to hear it, or with restart to stop it and check these files."
                    ),
                    FilesOfRun::Unknown => format!(
                        "{started} which files it started on is not known. Call run_check to hear it, or with restart to stop it and check these files."
                    ),
                }
            }
            OnTheseFiles::NeverRan => {
                String::from("never ran on these files: no pass or failure is on record.")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NeededCheck {
    pub check: String,
    pub covers: Option<Vec<String>>,
    pub called_for_by: Vec<String>,
    #[serde(flatten)]
    pub on_these_files: OnTheseFiles,
}

impl NeededCheck {
    fn in_words(&self) -> String {
        let every = match self.covers {
            Some(_) => "",
            None => "every change, here ",
        };
        format!(
            "- {}, called for by {every}{}: {}",
            self.check,
            called_for_in_words(&self.called_for_by),
            self.on_these_files.in_words()
        )
    }
}

pub(crate) fn called_for_in_words(by: &[String]) -> String {
    let named = by.len().min(PATHS_NAMED_PER_CHECK);
    let more = match by.len() - named {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", by[..named].join(", "))
}

pub(crate) struct ChangeHere {
    pub(crate) since: String,
    pub(crate) files: String,
    changed: Vec<String>,
}

impl ChangeHere {
    pub(crate) fn calling_for(&self, is_called_for_by: impl Fn(&str) -> bool) -> Vec<String> {
        self.changed
            .iter()
            .filter(|path| is_called_for_by(path))
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NeededChecks {
    pub since: String,
    pub changed: usize,
    pub checks: Vec<NeededCheck>,
    pub by_eye: Vec<NeededByEye>,
    pub covered_by_no_check: Vec<String>,
}

impl NeededChecks {
    pub fn in_words(&self) -> String {
        let left = format!(
            "commit {}, where this branch left the default branch",
            self.since
        );
        if self.changed == 0 {
            return format!("No file differs from {left}, so no check is called for.");
        }
        let mut lines = vec![format!(
            "Files that differ from {left}, counting what is uncommitted and untracked: {}.",
            self.changed
        )];
        if self.checks.is_empty() && self.by_eye.is_empty() {
            lines.push(String::from("They call for no check."));
        } else {
            lines.push(String::from("They call for these checks:"));
            lines.extend(self.checks.iter().map(NeededCheck::in_words));
            lines.extend(self.by_eye.iter().map(NeededByEye::in_words));
        }
        if !self.covered_by_no_check.is_empty() {
            lines.push(format!(
                "No check covers: {}.",
                self.covered_by_no_check.join(", ")
            ));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFiles {
    tree: String,
    call_for: Vec<(OwnerCheck, Vec<String>)>,
}

impl StagedFiles {
    pub fn call_for_no_check(&self) -> bool {
        self.call_for.is_empty()
    }

    pub fn needed_checks(&self, store: &mut Store) -> Result<Vec<NeededCheck>, Error> {
        self.call_for
            .iter()
            .map(|(check, called_for_by)| {
                Ok(NeededCheck {
                    check: check.run.name.clone(),
                    covers: check.covered_patterns().map(<[String]>::to_vec),
                    called_for_by: called_for_by.clone(),
                    on_these_files: on_record(store, &check.run, OnFiles::Commit(&self.tree))?,
                })
            })
            .collect()
    }
}

impl OwnerScope {
    pub fn files_staged_in_gits_index(&self) -> Result<StagedFiles, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let tree = git.run(&self.checkout, &["write-tree"])?;
        let head = git.ran(
            &self.checkout,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )?;
        let from = if head.code == Some(0) {
            head.stdout.trim_end().to_owned()
        } else {
            git.run(&self.checkout, &["hash-object", "-t", "tree", "/dev/null"])?
        };
        let changed = changed_files(&git, &self.checkout, &from, &tree)?;
        let call_for = self
            .may_run
            .iter()
            .map(|check| (check.clone(), check.called_for_by(&changed)))
            .filter(|(_, called_for_by)| !called_for_by.is_empty())
            .collect();
        Ok(StagedFiles { tree, call_for })
    }

    pub fn needed_checks(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        repo: &Repo,
        known: &OwnerChecks,
    ) -> Result<NeededChecks, Error> {
        Ok(self.needed_on_files(store, os, now, repo, known)?.0)
    }

    pub fn needed_checks_and_tree(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        repo: &Repo,
    ) -> Result<(NeededChecks, String), Error> {
        let (needed, files) = self.needed_on_files(store, os, now, repo, &OwnerChecks::new())?;
        Ok((needed, git_tree_of(&files).to_owned()))
    }

    pub(crate) fn change_here(&self, repo: &Repo) -> Result<ChangeHere, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let here = Repo {
            root: self.checkout.clone(),
            ..repo.clone()
        };
        let since = here.own_changes_start_with(&git, &here.branch, "HEAD")?;
        let files = files_as_they_stand(&self.checkout, &format!("{}-needed", self.server))?;
        let changed = changed_files(&git, &self.checkout, &since, git_tree_of(&files))?;
        Ok(ChangeHere {
            since,
            files,
            changed,
        })
    }

    pub(crate) fn needed_on_files(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        repo: &Repo,
        known: &OwnerChecks,
    ) -> Result<(NeededChecks, String), Error> {
        let change = self.change_here(repo)?;
        let by_eye = self.needed_by_eye(store, repo, &change)?;
        let mut checks = Vec::new();
        for (index, check) in self.may_run.iter().enumerate() {
            let called_for_by = check.called_for_by(&change.changed);
            if called_for_by.is_empty() {
                continue;
            }
            let so_far = self.runs_so_far(
                &mut Jobs::new(store, os),
                now,
                self.offer_of_check(index),
                &check.run,
                known,
            )?;
            let on_these_files = match so_far.to_hear() {
                Some(job) => OnTheseFiles::NotHeardYet {
                    job,
                    started_on: files_of(store, job, &change.files)?,
                },
                None => known.verdict_on(store, &check.run, &change.files)?,
            };
            checks.push(NeededCheck {
                check: check.run.name.clone(),
                covers: check.covered_patterns().map(<[String]>::to_vec),
                called_for_by,
                on_these_files,
            });
        }
        let covered_by_no_check = change.calling_for(|path| {
            !self
                .may_run
                .iter()
                .any(|check| check.is_called_for_by(path))
                && !self.by_eye.iter().any(|check| check.is_called_for_by(path))
        });
        let needed = NeededChecks {
            since: change.since,
            changed: change.changed.len(),
            checks,
            by_eye,
            covered_by_no_check,
        };
        Ok((needed, change.files))
    }
}

pub(crate) fn changed_files(
    git: &Git<'_>,
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<String>, Error> {
    let listed = git.run(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", from, to],
    )?;
    Ok(listed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect())
}
