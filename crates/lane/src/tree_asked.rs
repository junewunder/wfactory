use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::check_answer::{ABOUT_THE_TREE, GIVE_IT_AGAIN, MAY_NOT_BE_MEANT};
use crate::git::Git;
use crate::owner::OwnerScope;
use crate::workspace::hold_trees;
use crate::{DEFAULT_GIT_LIMIT, Error};

const MARK_BYTES: usize = 8;
pub(crate) const MARK_CHARS: usize = 2 * MARK_BYTES;

pub(crate) fn tree_mark(tree: &Path) -> String {
    let digest = Sha256::digest(real(tree).as_os_str().as_bytes());
    digest[..MARK_BYTES]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeAsked {
    pub tree: PathBuf,
    pub maybe_meant: Vec<PathBuf>,
    pub in_place_of: Option<PathBuf>,
}

impl TreeAsked {
    pub fn before(&self, answer: &str) -> String {
        let more = match (&self.in_place_of, self.maybe_meant.as_slice()) {
            (Some(checkout), _) => format!(
                "{GIVE_IT_AGAIN}a call with no directory is about {}.",
                checkout.display()
            ),
            (None, []) => String::from("."),
            (None, trees) => format!(
                "{MAY_NOT_BE_MEANT}files are newer than its last change in {}. To check another work tree, call run_check with its path as directory.",
                listed(trees)
            ),
        };
        format!("{ABOUT_THE_TREE}{}{more}\n{answer}", self.tree.display())
    }
}

fn listed(trees: &[PathBuf]) -> String {
    let shown: Vec<String> = trees
        .iter()
        .map(|tree| tree.display().to_string())
        .collect();
    shown.join(", ")
}

impl OwnerScope {
    pub fn in_the_tree(
        &self,
        state_dir: &Path,
        directory: Option<&Path>,
    ) -> Result<(OwnerScope, TreeAsked), Error> {
        let Some(given) = directory else {
            let maybe_meant = self.trees_changed_later(state_dir).unwrap_or_else(|error| {
                tracing::warn!(
                    name: "check.other_trees_unread",
                    owner_session = self.server,
                    checkout = %self.checkout.display(),
                    why = %error,
                    "check.other_trees_unread"
                );
                Vec::new()
            });
            return Ok(self.at(self.checkout.clone(), maybe_meant));
        };
        let asked = real(&self.checkout.join(given));
        if asked == real(&self.checkout) {
            return Ok(self.at(self.checkout.clone(), Vec::new()));
        }
        let others = self.other_trees(state_dir)?;
        if others.contains(&asked) {
            return Ok(self.at(asked, Vec::new()));
        }
        let accepted: Vec<PathBuf> = std::iter::once(self.checkout.clone())
            .chain(others)
            .collect();
        Err(Error::NotATreeToCheck {
            given: given.to_path_buf(),
            trees: listed(&accepted),
        })
    }

    fn at(&self, tree: PathBuf, maybe_meant: Vec<PathBuf>) -> (OwnerScope, TreeAsked) {
        let scope = OwnerScope {
            checkout: tree.clone(),
            starts_jobs_here: self.starts_jobs_here && tree == self.checkout,
            ..self.clone()
        };
        let in_place_of = (tree != self.checkout).then(|| self.checkout.clone());
        let asked = TreeAsked {
            tree,
            maybe_meant,
            in_place_of,
        };
        (scope, asked)
    }

    fn other_trees(&self, state_dir: &Path) -> Result<Vec<PathBuf>, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let held = hold_trees(state_dir)?;
        let listed = git.bytes(
            &self.checkout,
            &["worktree", "list", "--porcelain", "-z"],
            None,
        )?;
        drop(held);
        let (own, state_dir) = (real(&self.checkout), real(state_dir));
        Ok(with_files_checked_out(&listed)
            .into_iter()
            .filter_map(|tree| tree.canonicalize().ok())
            .filter(|tree| tree.is_dir() && *tree != own && !tree.starts_with(&state_dir))
            .collect())
    }

    fn trees_changed_later(&self, state_dir: &Path) -> Result<Vec<PathBuf>, Error> {
        let others = self.other_trees(state_dir)?;
        if others.is_empty() {
            return Ok(others);
        }
        let own = last_change(&self.checkout)?;
        let mut later = Vec::new();
        for tree in others {
            if last_change(&tree)? > own {
                later.push(tree);
            }
        }
        Ok(later)
    }
}

fn with_files_checked_out(listed: &[u8]) -> Vec<PathBuf> {
    let mut trees = Vec::new();
    for field in listed.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            trees.push(PathBuf::from(OsStr::from_bytes(path)));
        } else if field == b"bare" {
            trees.pop();
        }
    }
    trees
}

fn last_change(tree: &Path) -> Result<Option<SystemTime>, Error> {
    let listed = Git::limited_to(DEFAULT_GIT_LIMIT).bytes(
        tree,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
    )?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .filter_map(|name| tree.join(OsStr::from_bytes(name)).symlink_metadata().ok())
        .filter(|file| !file.is_dir())
        .filter_map(|file| file.modified().ok())
        .max())
}
