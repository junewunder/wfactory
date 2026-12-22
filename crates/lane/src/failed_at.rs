use std::path::Path;

use rusqlite::Connection;
use tracker::{CheckVerdict, CommitTree, UnitId};

use crate::check::RunCheck;
use crate::git::Git;
use crate::{DEFAULT_GIT_LIMIT, Error, ListedIssues};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedAt {
    pub commit: String,
    pub failures: Vec<String>,
    pub unit: UnitId,
}

pub fn failed_at(
    store: &Connection,
    root: &Path,
    rev: &str,
    check: &RunCheck,
) -> Result<Option<FailedAt>, Error> {
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let tip = format!("{rev}^{{commit}}");
    let commit = git.run(root, &["rev-parse", "--verify", "--end-of-options", &tip])?;
    let tree = git.run(root, &["rev-parse", &format!("{commit}^{{tree}}")])?;
    let at = CommitTree {
        commit: &commit,
        tree: &tree,
    };
    let latest = tracker::verdict_at_commit(store, &check.name, &check.command, at)?;
    Ok(latest
        .filter(|run| run.verdict == CheckVerdict::Fail)
        .map(|run| FailedAt {
            commit,
            failures: run.failures,
            unit: run.unit,
        }))
}

impl ListedIssues<'_> {
    pub fn failed_at(&self, rev: &str, check: &RunCheck) -> Result<Option<FailedAt>, Error> {
        failed_at(self.store, self.checkout, rev, check)
    }
}
