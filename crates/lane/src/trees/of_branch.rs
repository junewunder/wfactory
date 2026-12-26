use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use store::Store;

use super::{Entry, LeftAlone, Look, is_gone, is_of_wf, within_tree};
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
    removable: IgnoredFiles,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kept", rename_all = "snake_case")]
pub enum TreeKept {
    OfWf,
    Main,
    AskedFromIt { holds: Vec<String> },
    InUse { why: String, holds: Vec<String> },
    Locked { why: String, holds: Vec<String> },
    Holds { what: Vec<String> },
}

impl std::fmt::Display for TreeKept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeKept::OfWf => write!(f, "it is the factory's own"),
            TreeKept::Main => write!(f, "{}", LeftAlone::Main),
            TreeKept::AskedFromIt { holds } => {
                write!(f, "this was asked from inside it{}", and_it_holds(holds))
            }
            TreeKept::InUse { why, holds } | TreeKept::Locked { why, holds } => {
                write!(f, "{why}{}", and_it_holds(holds))
            }
            TreeKept::Holds { what } => write!(f, "it holds {}", what.join("; ")),
        }
    }
}

fn and_it_holds(holds: &[String]) -> String {
    match holds.is_empty() {
        true => String::new(),
        false => format!(", and it holds {}", holds.join("; ")),
    }
}

enum Now {
    NotListed,
    Stays(TreeKept),
    Goes {
        main: PathBuf,
        ignored: IgnoredFiles,
    },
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
        let held = hold_trees(self.state_dir)?;
        let ignored = match self.now(branch, tree)? {
            Now::NotListed => return Ok(None),
            Now::Stays(kept) => return Ok(Some(kept)),
            Now::Goes { ignored, .. } => ignored,
        };
        drop(held);
        if let Some(why) = ignored.remove().failed {
            return Err(Error::IgnoredFilesStay {
                path: tree.path.clone(),
                why,
            });
        }
        let _held = hold_trees(self.state_dir)?;
        let main = match self.now(branch, tree)? {
            Now::NotListed => return Ok(None),
            Now::Stays(kept) => return Ok(Some(kept)),
            Now::Goes { main, .. } => main,
        };
        let path = tree.path.to_string_lossy();
        self.git().run(&main, &["worktree", "remove", &path])?;
        tracing::info!(name: "trees.finished", tree = %path, commit = tree.commit, branch, "trees.finished");
        Ok(None)
    }

    fn now(&self, branch: &str, tree: &BranchTree) -> Result<Now, Error> {
        let TreesOnBranch { main, trees } = self.on(branch)?;
        let Some(again) = trees.into_iter().find(|now| now.path == tree.path) else {
            return Ok(Now::NotListed);
        };
        Ok(match again.kept {
            Some(kept) => Now::Stays(kept),
            None if again.commit != tree.commit => Now::Stays(TreeKept::InUse {
                why: String::from("a commit was made in it just now"),
                holds: Vec::new(),
            }),
            None => Now::Goes {
                main,
                ignored: again.removable,
            },
        })
    }

    fn judged(&self, look: &Look, entry: &Entry) -> Result<BranchTree, Error> {
        let gone = is_gone(&entry.path);
        let mut kept = self.left_alone(look, entry, gone);
        let mut removable = IgnoredFiles::default();
        let git = self.git();
        if let Some(
            TreeKept::AskedFromIt { holds }
            | TreeKept::InUse { holds, .. }
            | TreeKept::Locked { holds, .. },
        ) = &mut kept
            && !gone
        {
            *holds = match look.held_by_git(&git, entry) {
                Ok(held) => held.holds,
                Err(error) => vec![format!("what could not be read: {error}")],
            };
        }
        if kept.is_none() && !gone {
            let held = look.held_by_git(&git, entry)?;
            if held.holds.is_empty() {
                removable = IgnoredFiles::of(&git, &entry.path)?;
            } else {
                kept = Some(TreeKept::Holds { what: held.holds });
            }
        }
        Ok(BranchTree {
            path: entry.path.clone(),
            commit: entry.head.clone(),
            kept,
            ignored: removable
                .paths()
                .iter()
                .map(|path| within_tree(path, &entry.path))
                .collect(),
            removable,
        })
    }

    fn left_alone(&self, look: &Look, entry: &Entry, gone: bool) -> Option<TreeKept> {
        let in_use = |why: LeftAlone| TreeKept::InUse {
            why: why.to_string(),
            holds: Vec::new(),
        };
        if entry.is_main {
            return Some(TreeKept::Main);
        }
        if is_of_wf(self.state_dir, &entry.path) {
            return Some(TreeKept::OfWf);
        }
        if entry.path == real(self.root) {
            return Some(TreeKept::AskedFromIt { holds: Vec::new() });
        }
        if let Some(why) = &entry.locked {
            return Some(TreeKept::Locked {
                why: LeftAlone::Locked(why.clone()).to_string(),
                holds: Vec::new(),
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
