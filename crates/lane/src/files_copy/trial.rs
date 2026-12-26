use std::path::{Path, PathBuf};

use jobs::Job;

use super::{FilesCopy, GIT, io};
use crate::Error;
use crate::owner::fresh_server_id;
use crate::tools::resolve;
use crate::work::{NameGuard, hold, name_free};
use crate::workspace::hold_trees;

pub const TRIALS_DIR: &str = "trials";

#[derive(Debug)]
pub struct TrialTree {
    copy: FilesCopy,
    checkout: PathBuf,
    _held: NameGuard,
}

impl TrialTree {
    pub fn at_commit(state_dir: &Path, checkout: &Path, commit: &str) -> Result<TrialTree, Error> {
        let copy = FilesCopy {
            state_dir: resolve(state_dir.to_path_buf())?,
            under: TRIALS_DIR,
            id: fresh_server_id(),
        };
        let trial = TrialTree::holding(copy, checkout)?;
        match trial.check_out(commit) {
            Ok(()) => Ok(trial),
            Err(error) => {
                trial.copy.remove_or_warn(checkout);
                Err(error)
            }
        }
    }

    pub fn left_by_ended_runs(state_dir: &Path, checkout: &Path) -> Result<Vec<TrialTree>, Error> {
        let mut left = Vec::new();
        for copy in FilesCopy::all_in(state_dir, TRIALS_DIR)? {
            if name_free(&copy.state_dir, copy.under, &copy.id)? {
                left.push(TrialTree::holding(copy, checkout)?);
            }
        }
        Ok(left)
    }

    fn holding(copy: FilesCopy, checkout: &Path) -> Result<TrialTree, Error> {
        Ok(TrialTree {
            _held: hold(&copy.state_dir, copy.under, &copy.id)?,
            copy,
            checkout: checkout.to_path_buf(),
        })
    }

    fn check_out(&self, commit: &str) -> Result<(), Error> {
        let dir = self.copy.dir();
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let _trees = hold_trees(&self.copy.state_dir)?;
        let tree = self.dir().to_string_lossy().into_owned();
        GIT.run(
            &self.checkout,
            &["worktree", "add", "-q", "--detach", &tree, commit],
        )?;
        tracing::info!(name: "copy.made", copy = self.copy.id, files = commit, "copy.made");
        Ok(())
    }

    pub fn dir(&self) -> PathBuf {
        self.copy.tree()
    }

    pub fn is_worked_by(&self, job: &Job) -> bool {
        self.copy.is_worked_by(job)
    }

    pub fn tracked_files_changed_since(&self, commit: &str) -> Result<Vec<String>, Error> {
        let changed = GIT.run(
            &self.dir(),
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "-z",
                commit,
                "--",
            ],
        )?;
        Ok(changed
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub fn remove(self) -> Result<(), Error> {
        self.copy.remove(&self.checkout)
    }

    pub fn remove_or_warn(self) {
        self.copy.remove_or_warn(&self.checkout);
    }
}
