use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use store::Store;

use super::{Entry, LeftAlone, Look, is_gone, is_of_wf, shown};
use crate::Error;
use crate::git::Git;
use crate::ignored_files::IgnoredFiles;
use crate::tree_asked::real;
use crate::workspace::hold_trees;

#[derive(Clone, Copy)]
pub struct BranchTrees<'a> {
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub store: Option<&'a Store>,
    pub git_limit: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreesOnBranch {
    pub main: PathBuf,
    pub trees: Vec<BranchTree>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTree {
    pub path: PathBuf,
    pub commit: Option<String>,
    pub kept: Option<TreeKept>,
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kept", rename_all = "snake_case")]
pub enum TreeKept {
    OfWf,
    Main,
    AskedFromIt,
    InUse { why: String },
    Locked { why: String },
    Holds { what: Vec<String> },
}

impl std::fmt::Display for TreeKept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeKept::OfWf => write!(f, "it is the factory's own"),
            TreeKept::Main => write!(f, "{}", LeftAlone::Main),
            TreeKept::AskedFromIt => write!(f, "this was asked from inside it"),
            TreeKept::InUse { why } | TreeKept::Locked { why } => write!(f, "{why}"),
            TreeKept::Holds { what } => write!(f, "it holds {}", what.join("; ")),
        }
    }
}

impl BranchTrees<'_> {
    fn git(&self) -> Git<'static> {
        Git::limited_to(self.git_limit)
    }

    pub fn on(&self, branch: &str) -> Result<TreesOnBranch, Error> {
        let look = Look::around(&self.git(), self.root, self.store, Vec::new())?;
        let main = look
            .entries
            .first()
            .map_or_else(|| self.root.to_path_buf(), |main| main.path.clone());
        let trees = look
            .entries
            .iter()
            .filter(|entry| entry.branch.as_deref() == Some(branch))
            .map(|entry| self.judged(&look, entry))
            .collect::<Result<_, _>>()?;
        Ok(TreesOnBranch { main, trees })
    }

    pub fn remove(&self, branch: &str, tree: &BranchTree) -> Result<Option<TreeKept>, Error> {
        let _held = hold_trees(self.state_dir)?;
        let now = self.on(branch)?;
        let Some(again) = now.trees.into_iter().find(|now| now.path == tree.path) else {
            return Ok(None);
        };
        if again.kept.is_some() {
            return Ok(again.kept);
        }
        if again.commit != tree.commit {
            return Ok(Some(TreeKept::InUse {
                why: String::from("a commit was made in it just now"),
            }));
        }
        let path = tree.path.to_string_lossy();
        self.git().run(&now.main, &["worktree", "remove", &path])?;
        tracing::info!(name: "trees.finished", tree = %path, commit = tree.commit, branch, "trees.finished");
        Ok(None)
    }

    fn judged(&self, look: &Look, entry: &Entry) -> Result<BranchTree, Error> {
        let gone = is_gone(&entry.path);
        let mut kept = self.left_alone(look, entry, gone);
        let mut ignored = Vec::new();
        if kept.is_none() && !gone {
            let git = self.git();
            let held = look.held_by_git(&git, entry)?;
            if held.holds.is_empty() {
                ignored = shown(&IgnoredFiles::of(&git, &entry.path)?, &entry.path)
                    .into_iter()
                    .map(|ignored| ignored.path)
                    .collect();
            } else {
                kept = Some(TreeKept::Holds { what: held.holds });
            }
        }
        Ok(BranchTree {
            path: entry.path.clone(),
            commit: entry.head.clone(),
            kept,
            ignored,
        })
    }

    fn left_alone(&self, look: &Look, entry: &Entry, gone: bool) -> Option<TreeKept> {
        let in_use = |why: LeftAlone| TreeKept::InUse {
            why: why.to_string(),
        };
        if entry.is_main {
            return Some(TreeKept::Main);
        }
        if is_of_wf(self.state_dir, &entry.path) {
            return Some(TreeKept::OfWf);
        }
        if entry.path == real(self.root) {
            return Some(TreeKept::AskedFromIt);
        }
        if let Some(why) = &entry.locked {
            return Some(TreeKept::Locked {
                why: LeftAlone::Locked(why.clone()).to_string(),
            });
        }
        if gone {
            return None;
        }
        look.last_session(&entry.path)
            .filter(|session| session.open)
            .map(LeftAlone::Session)
            .or_else(|| look.process_in(&entry.path))
            .map(in_use)
    }
}
