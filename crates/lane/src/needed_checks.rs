use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jobs::JobId;
use os::Os;
use packages::Package;
use serde::Serialize;
use store::Store;

use crate::already_passed::OnFiles;
use crate::check::{Globs, RunCheck};
use crate::check_by_eye::NeededByEye;
use crate::check_fix::CheckFix;
use crate::each_package::{
    CalledFor, Calls, EachPackage, ForPackages, OnePackage, PackagesUnread, calls_of,
    name_with_a_place, on_package, package_asked_for, packages_in, readiness_on, started_as,
};
use crate::files_here::{files_as_they_stand, git_tree_of, submodules_of};
use crate::git::Git;
use crate::left_to_ci::OfCi;
use crate::listed_targets::ListedTargets;
use crate::owner::OwnerScope;
use crate::owner_check::{AskedFiles, CheckTarget, EarlierRun, OwnerChecks, files_of};
use crate::ready_first::Readiness;
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

pub const PATHS_NAMED_PER_CHECK: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorCheck {
    pub run: RunCheck,
    covers: Option<Globs>,
    does_not_cover: Option<Globs>,
    target: Option<CheckTarget>,
    listed: Option<ListedTargets>,
    packages: Option<ForPackages>,
    pass_holds_for: Option<OnePackage>,
    fix: Option<CheckFix>,
    readiness: Option<Readiness>,
    on_a_copy: bool,
}

impl From<RunCheck> for OperatorCheck {
    fn from(run: RunCheck) -> OperatorCheck {
        OperatorCheck {
            run,
            covers: None,
            does_not_cover: None,
            target: None,
            listed: None,
            packages: None,
            pass_holds_for: None,
            fix: None,
            readiness: None,
            on_a_copy: false,
        }
    }
}

impl OperatorCheck {
    pub fn covers(
        self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<OperatorCheck, Error> {
        Ok(OperatorCheck {
            covers: self.paths(patterns)?,
            ..self
        })
    }

    pub fn does_not_cover(
        self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<OperatorCheck, Error> {
        Ok(OperatorCheck {
            does_not_cover: self.paths(patterns)?,
            ..self
        })
    }

    fn paths(
        &self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Option<Globs>, Error> {
        let paths = Globs::new(patterns, |pattern, why| Error::BadCoveredPattern {
            check: self.run.name.clone(),
            pattern,
            why,
        })?;
        Ok(Some(paths).filter(|paths| !paths.patterns().is_empty()))
    }

    pub fn on_a_target(self, target: CheckTarget) -> OperatorCheck {
        OperatorCheck {
            target: Some(target),
            ..self
        }
    }

    pub fn on_a_listed_target(self, targets: ListedTargets) -> OperatorCheck {
        OperatorCheck {
            listed: Some(targets),
            ..self
        }
    }

    pub fn listed_targets(&self) -> Option<&ListedTargets> {
        self.listed.as_ref()
    }

    pub fn runs_whole(&self) -> bool {
        self.listed.is_none()
    }

    pub fn fixed_by(self, fix: impl Into<CheckFix>) -> OperatorCheck {
        OperatorCheck {
            fix: Some(fix.into()),
            ..self
        }
    }

    pub fn fix(&self) -> Option<&CheckFix> {
        self.fix.as_ref()
    }

    pub fn only_when_ready(self, readiness: Readiness) -> Result<OperatorCheck, Error> {
        Ok(OperatorCheck {
            readiness: Some(readiness.that_can_be_asked(&self.run.name)?),
            ..self
        })
    }

    pub fn on_a_copy(self) -> OperatorCheck {
        OperatorCheck {
            on_a_copy: true,
            ..self
        }
    }

    pub fn runs_on_a_copy(&self) -> bool {
        self.on_a_copy
    }

    pub fn readiness(&self) -> Option<&Readiness> {
        self.readiness.as_ref()
    }

    pub fn for_each_package(self, each: EachPackage) -> Result<OperatorCheck, Error> {
        Ok(OperatorCheck {
            packages: Some(ForPackages::of(&self.run, each)?),
            ..self
        })
    }

    pub fn runs_for_each_package(&self) -> bool {
        self.packages.is_some()
    }

    pub fn pass_holds_by_its_packages_files(&self) -> bool {
        self.packages
            .as_ref()
            .is_some_and(|packages| packages.pass_holds_by_its_files)
    }

    pub fn passing_on_exact_files_alone(self) -> OperatorCheck {
        OperatorCheck {
            packages: self.packages.map(ForPackages::passing_on_exact_files_alone),
            pass_holds_for: None,
            ..self
        }
    }

    pub fn name_to_ask_for(&self) -> String {
        match self.packages {
            Some(_) => name_with_a_place(&self.run),
            None => self.run.name.clone(),
        }
    }

    pub fn is_asked_for_by(&self, name: &str) -> bool {
        match self.packages {
            Some(_) => package_asked_for(&self.run, name).is_some(),
            None => self.run.name == name,
        }
    }

    pub fn runs_in(&self, checkout: &Path, tree: &str) -> Result<Vec<OperatorCheck>, Error> {
        let Some(packages) = &self.packages else {
            return Ok(vec![self.clone()]);
        };
        Ok(packages_in(packages.workspace, checkout, tree)?
            .iter()
            .map(|package| self.on_one_package(package))
            .collect())
    }

    pub(crate) fn packages(&self) -> Option<&ForPackages> {
        self.packages.as_ref()
    }

    pub(crate) fn pass_holds_for(&self) -> Option<&OnePackage> {
        self.pass_holds_for.as_ref()
    }

    pub(crate) fn on_one_package(&self, package: &Package) -> OperatorCheck {
        OperatorCheck {
            run: on_package(&self.run, package),
            packages: None,
            pass_holds_for: self
                .packages
                .as_ref()
                .and_then(|packages| packages.pass_holds_for(package)),
            readiness: self
                .readiness
                .as_ref()
                .map(|readiness| readiness_on(readiness, package)),
            ..self.clone()
        }
    }

    pub(crate) fn run_started_as(&self, command: &[String]) -> RunCheck {
        self.packages
            .as_ref()
            .and_then(|_| started_as(&self.run, command))
            .unwrap_or_else(|| self.run.clone())
    }

    pub fn target(&self) -> Option<&CheckTarget> {
        self.target.as_ref()
    }

    pub fn covered_patterns(&self) -> Option<&[String]> {
        self.covers.as_ref().map(Globs::patterns)
    }

    pub fn patterns_not_covered(&self) -> &[String] {
        self.does_not_cover.as_ref().map_or(&[], Globs::patterns)
    }

    pub(crate) fn is_called_for_by(&self, path: &str) -> bool {
        let is_matched = |paths: &Globs| paths.matches(path);
        self.runs_whole()
            && self.covers.as_ref().is_none_or(is_matched)
            && !self.does_not_cover.as_ref().is_some_and(is_matched)
    }

    pub(crate) fn called_for_by(&self, changed: &[String]) -> Vec<String> {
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
                "on {}, as job {} at {}. Its full output is in {}.",
                run.holds_by.which_files(),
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
    #[serde(skip)]
    pub(crate) offered: usize,
    #[serde(skip)]
    pub(crate) asks_for: OperatorCheck,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    pub covers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub does_not_cover: Vec<String>,
    pub called_for_by: Vec<String>,
    #[serde(flatten)]
    pub on_these_files: OnTheseFiles,
}

impl NeededCheck {
    fn in_words(&self) -> String {
        let every = match (&self.covers, &self.package) {
            (None, None) if self.does_not_cover.is_empty() => "every change, here ",
            _ => "",
        };
        format!(
            "- {}, called for by {every}{}: {}{}",
            self.check,
            called_for_in_words(&self.called_for_by),
            self.on_these_files.in_words(),
            self.fix_after_a_failure()
        )
    }

    pub(crate) fn fix_after_a_failure(&self) -> String {
        match (&self.on_these_files, self.asks_for.fix()) {
            (OnTheseFiles::Failed(_), Some(fix)) => format!(" {}", fix.offered_in_words()),
            _ => String::new(),
        }
    }
}

impl CalledFor {
    fn needed(self, on_these_files: OnTheseFiles) -> NeededCheck {
        NeededCheck {
            check: self.check.run.name.clone(),
            offered: self.offered,
            does_not_cover: self.check.patterns_not_covered().to_vec(),
            asks_for: self.check,
            package: self.package,
            covers: self.covers,
            called_for_by: self.by,
            on_these_files,
        }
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
    pub(crate) changed: Vec<String>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages_unread: Vec<PackagesUnread>,
    #[serde(skip_serializing_if = "OfCi::says_nothing")]
    pub ci: OfCi,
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
        lines.extend(self.packages_unread.iter().map(PackagesUnread::in_words));
        if !self.covered_by_no_check.is_empty() {
            lines.push(format!(
                "No check covers: {}.",
                self.covered_by_no_check.join(", ")
            ));
        }
        lines.extend(self.ci.in_words());
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFiles {
    checkout: PathBuf,
    tree: String,
    call_for: Vec<CalledFor>,
    packages_unread: Vec<PackagesUnread>,
}

impl StagedFiles {
    pub fn call_for_no_check(&self) -> bool {
        self.call_for.is_empty()
    }

    pub fn packages_unread(&self) -> &[PackagesUnread] {
        &self.packages_unread
    }

    pub fn needed_checks(&self, store: &mut Store) -> Result<Vec<NeededCheck>, Error> {
        self.call_for
            .iter()
            .map(|called| {
                let files = AskedFiles {
                    all: OnFiles::Commit(&self.tree),
                    of_package: called.files_of_its_package(&self.checkout, OnFiles::Commit),
                };
                let on_these_files =
                    OwnerChecks::new().verdict_on(store, &called.check.run, files)?;
                Ok(called.clone().needed(on_these_files))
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
        let Calls { checks, unread } =
            calls_of(&self.may_run, &self.checkout, (&from, &tree), &changed)?;
        Ok(StagedFiles {
            checkout: self.checkout.clone(),
            tree,
            call_for: checks,
            packages_unread: unread,
        })
    }

    pub fn needed_checks(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        repo: &Repo,
        known: &OwnerChecks,
    ) -> Result<NeededChecks, Error> {
        let change = self.change_here(repo)?;
        let ci = self.of_ci(repo, &change);
        let (needed, _) = self.needed_for(store, os, now, (repo, change), known)?;
        Ok(NeededChecks { ci, ..needed })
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
        self.needed_for(store, os, now, (repo, change), known)
    }

    fn needed_for(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        (repo, change): (&Repo, ChangeHere),
        known: &OwnerChecks,
    ) -> Result<(NeededChecks, String), Error> {
        let by_eye = self.needed_by_eye(store, repo, &change)?;
        let ends = (change.since.as_str(), change.files.as_str());
        let calls = calls_of(&self.may_run, &self.checkout, ends, &change.changed)?;
        let covered: BTreeSet<&str> = calls
            .checks
            .iter()
            .flat_map(|called| called.by.iter().map(String::as_str))
            .collect();
        let covered_by_no_check = change.calling_for(|path| {
            !covered.contains(path) && !self.by_eye.iter().any(|check| check.is_called_for_by(path))
        });
        let mut checks = Vec::new();
        for called in calls.checks {
            let so_far = self.runs_so_far(
                (store, os),
                now,
                self.offer_of_check(called.offered),
                &called.check.run,
                known,
            )?;
            let on_these_files = match so_far.to_hear() {
                Some(job) => OnTheseFiles::NotHeardYet {
                    job,
                    started_on: files_of(store, job, &change.files)?,
                },
                None => {
                    let of_package = called.files_of_its_package(&self.checkout, OnFiles::Here);
                    let files = AskedFiles::here(&change.files, of_package);
                    known.verdict_on(store, &called.check.run, files)?
                }
            };
            checks.push(called.needed(on_these_files));
        }
        let needed = NeededChecks {
            since: change.since,
            changed: change.changed.len(),
            checks,
            by_eye,
            covered_by_no_check,
            packages_unread: calls.unread,
            ci: OfCi::default(),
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

pub(crate) fn files_that_differ(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<Option<BTreeSet<String>>, Error> {
    let tree = git_tree_of(from);
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let kept = git.ran(dir, &["cat-file", "-e", &format!("{tree}^{{tree}}")])?;
    if kept.code != Some(0) {
        return Ok(None);
    }
    Ok(Some(
        changed_files(&git, dir, tree, git_tree_of(to))?
            .into_iter()
            .chain(
                submodules_of(from)
                    .not_checked_out
                    .symmetric_difference(&submodules_of(to).not_checked_out)
                    .cloned(),
            )
            .collect(),
    ))
}
