use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jobs::{JobId, load_job};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{CheckVerdict, Tracker, UnitId};

use crate::check::{Judged, RunCheck};
use crate::check_answer::check_and_target;
use crate::files_here::{a_commit_can_hold, git_tree_of, hold_submodules};
use crate::finished_check::FinishedCheck;
use crate::git::Git;
use crate::needed_checks::files_that_differ;
use crate::owner::OwnerScope;
use crate::tests_ran::pass_of_job_counts;
use crate::tools::SessionScope;
use crate::tree_asked::real;
use crate::what_failed::words_of_the_failure;
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

const LISTED_ONE_BY_ONE: usize = 20;
const NOT_KNOWN_TO_HAVE_STAYED: &str =
    "Files changed after this run started, or could not be read at its end";
const TOP_FOLDER: &str = "the top folder";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PassedOn {
    ThisBranchOrWorkTree,
    ACommitOfThisBranch,
    TheCommitItStartedFrom(String),
}

impl PassedOn {
    fn in_words(&self) -> String {
        match self {
            PassedOn::ThisBranchOrWorkTree => String::from("on this branch or in this work tree"),
            PassedOn::ACommitOfThisBranch => {
                String::from("on the files of a commit of this branch")
            }
            PassedOn::TheCommitItStartedFrom(commit) => {
                format!("at commit {commit}, where this branch left the default branch")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinceItsPass {
    pub check: String,
    pub at: Timestamp,
    pub job: Option<JobId>,
    pub passed_on: PassedOn,
    pub files_stayed: bool,
    pub named_by_the_failure: Vec<String>,
    pub others: Vec<String>,
}

impl SinceItsPass {
    pub fn in_words(&self) -> String {
        let job = self
            .job
            .map_or_else(String::new, |job| format!(", as job {job}"));
        let passed = format!(
            "Before this failure, {} passed at {}{job}, {}.",
            self.check,
            self.at,
            self.passed_on.in_words()
        );
        let changed = self.named_by_the_failure.len() + self.others.len();
        if changed == 0 && !self.files_stayed {
            return format!(
                "{passed} This run started on the same files. {NOT_KNOWN_TO_HAVE_STAYED}, so such a change may be the cause."
            );
        }
        if changed == 0 {
            return format!(
                "{passed} Nothing changed between the files it passed on and those it failed on, so the cause lies elsewhere, such as in a file git ignores or outside this checkout."
            );
        }
        let (until, left_out) = if self.files_stayed {
            ("this failure", String::new())
        } else {
            (
                "the start of this run",
                format!(" {NOT_KNOWN_TO_HAVE_STAYED}, so this may leave out the cause."),
            )
        };
        if changed <= LISTED_ONE_BY_ONE {
            let files: Vec<&str> = self
                .named_by_the_failure
                .iter()
                .chain(&self.others)
                .map(String::as_str)
                .collect();
            return format!(
                "{passed} Changed between that pass and {until}: {}.{left_out}",
                files.join(", ")
            );
        }
        let named = match self.named_by_the_failure.as_slice() {
            [] => String::new(),
            named => format!(" The failure names {}.", first_of(named)),
        };
        format!(
            "{passed}{named} Changed between that pass and {until}: {changed} files, in {}.{left_out}",
            first_of(&self.folders())
        )
    }

    fn folders(&self) -> Vec<String> {
        let mut files_in: BTreeMap<&str, usize> = BTreeMap::new();
        for file in self.named_by_the_failure.iter().chain(&self.others) {
            let folder = file
                .rsplit_once('/')
                .map_or(TOP_FOLDER, |(folder, _)| folder);
            *files_in.entry(folder).or_default() += 1;
        }
        let mut most_first: Vec<(&str, usize)> = files_in.into_iter().collect();
        most_first.sort_by_key(|(_, files)| Reverse(*files));
        most_first
            .into_iter()
            .map(|(folder, files)| format!("{folder} ({files})"))
            .collect()
    }
}

fn first_of(names: &[String]) -> String {
    let shown = names.len().min(LISTED_ONE_BY_ONE);
    let more = match names.len() - shown {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", names[..shown].join(", "))
}

fn split_by_the_failure(changed: BTreeSet<String>, failure: &str) -> (Vec<String>, Vec<String>) {
    let ends_with_path = |whole: &str, end: &str| {
        whole
            .strip_suffix(end)
            .is_some_and(|before| before.ends_with('/'))
    };
    let words: BTreeSet<&str> = failure
        .split(|c: char| c.is_whitespace() || "\"'`():,<>".contains(c))
        .map(|word| word.trim_start_matches("./").trim_end_matches('.'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut named: BTreeSet<&str> = BTreeSet::new();
    for word in words {
        if let Some(path) = changed.get(word) {
            named.insert(path);
        } else if word.starts_with('/') {
            let below_the_checkout = changed.iter().filter(|path| ends_with_path(word, path));
            named.extend(
                below_the_checkout
                    .max_by_key(|path| path.len())
                    .map(String::as_str),
            );
        } else if word.contains('/') {
            let mut below_a_folder = changed.iter().filter(|path| ends_with_path(path, word));
            if let (Some(only), None) = (below_a_folder.next(), below_a_folder.next()) {
                named.insert(only);
            }
        }
    }
    let (named, others) = changed
        .iter()
        .cloned()
        .partition(|path| named.contains(path.as_str()));
    (named, others)
}

struct Pass {
    unit: Option<UnitId>,
    ran_in: Option<PathBuf>,
    files: String,
    job: Option<JobId>,
    at: Timestamp,
}

struct Start {
    commit: String,
    tree: String,
    trees_since: BTreeSet<String>,
}

struct Here<'a> {
    unit: Option<UnitId>,
    tree: &'a Path,
}

impl Here<'_> {
    fn start(&self, repo: &Repo) -> Result<Start, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let here = Repo {
            root: self.tree.to_path_buf(),
            ..repo.clone()
        };
        let commit = here.own_changes_start_with(&git, &here.branch, "HEAD")?;
        let tree = git.run(self.tree, &["rev-parse", &format!("{commit}^{{tree}}")])?;
        let trees_since = git
            .run(
                self.tree,
                &[
                    "rev-list",
                    "--no-commit-header",
                    "--format=%T",
                    &format!("{commit}..HEAD"),
                ],
            )?
            .lines()
            .map(String::from)
            .filter(|since| *since != tree)
            .collect();
        Ok(Start {
            commit,
            tree,
            trees_since,
        })
    }

    fn passed_on(&self, pass: &Pass, start: Option<&Start>) -> Option<PassedOn> {
        let of_this_unit = self.unit.is_some() && pass.unit == self.unit;
        let ran_here = || {
            pass.ran_in
                .as_deref()
                .is_some_and(|dir| real(dir) == real(self.tree))
        };
        if of_this_unit || ran_here() {
            return Some(PassedOn::ThisBranchOrWorkTree);
        }
        let start = start.filter(|_| a_commit_can_hold(&pass.files))?;
        let tree = git_tree_of(&pass.files);
        if start.trees_since.contains(tree) {
            Some(PassedOn::ACommitOfThisBranch)
        } else if start.tree == tree {
            Some(PassedOn::TheCommitItStartedFrom(start.commit.clone()))
        } else {
            None
        }
    }

    fn since_its_pass(
        &self,
        store: &mut Store,
        repo: &Repo,
        check: &RunCheck,
        finished: &FinishedCheck,
    ) -> Result<Option<SinceItsPass>, Error> {
        let Some((failed_on, files_stayed)) = files_it_ran_on(store, finished.job)? else {
            return Ok(None);
        };
        let Some(failed_at) = load_job(store.sql()?, finished.job)?.ended_at else {
            return Ok(None);
        };
        let start = self
            .start(repo)
            .inspect_err(|error| unread(check, finished.job, error))
            .ok();
        let mut nearest_first: Vec<(PassedOn, Pass)> = passes_of(store, check, &failed_on)?
            .into_iter()
            .filter(|pass| pass.at <= failed_at)
            .filter_map(|pass| Some((self.passed_on(&pass, start.as_ref())?, pass)))
            .collect();
        nearest_first.sort_by(|(on, pass), (other_on, other)| {
            on.cmp(other_on)
                .then_with(|| (other.at, other.job).cmp(&(pass.at, pass.job)))
        });
        let mut cannot_be_compared = BTreeSet::new();
        for (passed_on, pass) in nearest_first {
            if cannot_be_compared.contains(&pass.files) {
                continue;
            }
            if let Some(job) = pass.job
                && !pass_of_job_counts(store, check, job)?
            {
                continue;
            }
            let changed = files_that_differ(self.tree, &pass.files, &failed_on)
                .inspect_err(|error| unread(check, finished.job, error))
                .ok()
                .flatten()
                .filter(|changed| {
                    !changed.is_empty() || git_tree_of(&pass.files) == git_tree_of(&failed_on)
                });
            let Some(changed) = changed else {
                cannot_be_compared.insert(pass.files);
                continue;
            };
            let failure =
                words_of_the_failure(finished.what_failed.as_deref(), &finished.output_tail);
            let (named_by_the_failure, others) = split_by_the_failure(changed, &failure);
            return Ok(Some(SinceItsPass {
                check: check_and_target(&finished.check, finished.target.as_deref()),
                at: pass.at,
                job: pass.job,
                passed_on,
                files_stayed,
                named_by_the_failure,
                others,
            }));
        }
        Ok(None)
    }

    fn noted(
        &self,
        store: &mut Store,
        repo: &Repo,
        check: Result<RunCheck, Error>,
        finished: &FinishedCheck,
    ) -> Option<SinceItsPass> {
        if !matches!(finished.judged, Judged::Fail { .. }) {
            return None;
        }
        let check = check.ok()?;
        self.since_its_pass(store, repo, &check, finished)
            .inspect_err(|error| unread(&check, finished.job, error))
            .ok()
            .flatten()
    }
}

fn unread(check: &RunCheck, job: JobId, error: &Error) {
    tracing::warn!(
        name: "check.changes_since_its_pass_unread",
        check = check.name,
        job = job.0,
        why = %error,
        "check.changes_since_its_pass_unread"
    );
}

fn files_it_ran_on(store: &Store, job: JobId) -> Result<Option<(String, bool)>, Error> {
    Ok(store
        .sql()?
        .query_row(
            "SELECT started_on, failed_on IS started_on FROM session_check_tree WHERE job = ?1
             UNION ALL
             SELECT started_on, ended_on IS started_on FROM owner_check_run
             WHERE job = ?1 AND started_on IS NOT NULL",
            params![job.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn passes_of(store: &mut Store, check: &RunCheck, failed_on: &str) -> Result<Vec<Pass>, Error> {
    let rows: Vec<(i64, Option<i64>, String)> = store
        .sql()?
        .prepare(
            "SELECT job, unit, started_on FROM session_check_tree
             WHERE check_name = ?1 AND command = ?2 AND passed_on IS NOT NULL
             UNION ALL
             SELECT job, NULL, started_on FROM owner_check_run
             WHERE check_name = ?1 AND command = ?2 AND verdict = 'pass' AND ended_on = started_on",
        )?
        .query_map(
            params![check.name, serde_json::to_string(&check.command)?],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut passes = Vec::new();
    for (job, unit, files) in rows {
        let job = load_job(store.sql()?, JobId(job))?;
        let Some(at) = job.ended_at else {
            continue;
        };
        passes.push(Pass {
            unit: unit.map(UnitId),
            ran_in: Some(job.spec.dir),
            files,
            job: Some(job.id),
            at,
        });
    }
    let of_steps = Tracker::new(store).runs_on_trees(&check.name, &check.command)?;
    for run in of_steps {
        let files = match run.files {
            Some(files) => files,
            None if hold_submodules(failed_on) => continue,
            None => run.tree,
        };
        if run.verdict != Some(CheckVerdict::Pass) {
            continue;
        }
        let ran_in = match run.job {
            Some(job) => Some(load_job(store.sql()?, JobId(job))?.spec.dir),
            None => None,
        };
        passes.push(Pass {
            unit: Some(run.unit),
            ran_in,
            files,
            job: run.job.map(JobId),
            at: run.at,
        });
    }
    Ok(passes)
}

impl OwnerScope {
    pub fn since_its_pass(
        &self,
        store: &mut Store,
        repo: &Repo,
        finished: &FinishedCheck,
    ) -> Option<SinceItsPass> {
        let check = self.run_asked_for(&finished.check, finished.target.as_deref());
        Here {
            unit: None,
            tree: &self.checkout,
        }
        .noted(store, repo, check, finished)
    }
}

impl SessionScope {
    pub fn since_its_pass(
        &self,
        store: &mut Store,
        repo: &Repo,
        finished: &FinishedCheck,
    ) -> Option<SinceItsPass> {
        let check = self
            .ask
            .may_run
            .iter()
            .find(|check| check.name == finished.check)?;
        Here {
            unit: Some(self.unit.id),
            tree: &self.workspace,
        }
        .noted(store, repo, Ok(check.clone()), finished)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use jiff::Timestamp;

    use super::{PassedOn, SinceItsPass, split_by_the_failure};

    fn split(changed: &[&str], failure: &str) -> (Vec<String>, Vec<String>) {
        let changed: BTreeSet<String> = changed.iter().copied().map(String::from).collect();
        split_by_the_failure(changed, failure)
    }

    fn named(changed: &[&str], failure: &str) -> Vec<String> {
        split(changed, failure).0
    }

    #[test]
    fn a_file_counts_as_named_by_its_path_an_absolute_one_or_the_only_one_it_can_end() {
        let changed = ["a/src/lib.rs", "b/src/lib.rs", "b/src/run.rs", "run.rs"];
        for (failure, expected) in [
            ("panicked at a/src/lib.rs:3:5:", &["a/src/lib.rs"][..]),
            ("File \"/repo/b/src/lib.rs\", line 3", &["b/src/lib.rs"]),
            ("--> src/run.rs:1:1", &["b/src/run.rs"]),
            ("panicked at /repo/b/src/run.rs:1:1:", &["b/src/run.rs"]),
            ("--> src/lib.rs:1:1", &[]),
            ("see ./run.rs.", &["run.rs"]),
            ("rerun.rs and lib.rs", &[]),
        ] {
            assert_eq!(named(&changed, failure), expected, "{failure}");
        }
    }

    #[test]
    fn past_twenty_files_the_count_and_the_folders_are_given_after_those_the_failure_names() {
        let in_words = |count: usize| {
            let mut changed: Vec<String> = (1..count).map(|n| format!("src/{n:02}.rs")).collect();
            changed.push(String::from("z.rs"));
            let changed: Vec<&str> = changed.iter().map(String::as_str).collect();
            let (named_by_the_failure, others) = split(&changed, "z.rs:1:1");
            SinceItsPass {
                check: String::from("gate"),
                at: Timestamp::UNIX_EPOCH,
                job: None,
                passed_on: PassedOn::ThisBranchOrWorkTree,
                files_stayed: true,
                named_by_the_failure,
                others,
            }
            .in_words()
        };
        let twenty = in_words(20);
        assert!(twenty.contains("failure: z.rs, src/01.rs, "), "{twenty}");
        assert!(twenty.ends_with(", src/19.rs."), "{twenty}");
        let more = in_words(21);
        assert!(
            more.ends_with(
                "The failure names z.rs. Changed between that pass and this failure: 21 files, in src (20), the top folder (1)."
            ),
            "{more}"
        );
    }
}
