use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

const WORKTREES_OF_CLAUDE_CODE: &str = ".claude/worktrees";
const OF_GIT: &str = ".git";

pub struct Checkouts(BTreeSet<PathBuf>);

impl Checkouts {
    pub fn new(work_trees: impl Iterator<Item = PathBuf>) -> Checkouts {
        let as_named_and_as_found = work_trees.flat_map(|tree| {
            let found = tree.canonicalize().ok();
            [Some(tree), found].into_iter().flatten()
        });
        Checkouts(as_named_and_as_found.collect())
    }

    fn holds(&self, path: &Path) -> bool {
        path.ancestors().any(|folder| self.0.contains(folder))
    }

    #[must_use]
    pub fn with_the_one_it_started_in(&self, folder: Option<&Path>) -> Checkouts {
        let gone = folder
            .filter(|folder| !self.holds(folder))
            .map(Path::to_path_buf);
        Checkouts(self.0.iter().cloned().chain(gone).collect())
    }

    pub fn inside<'f>(&self, file: &'f Path) -> Option<&'f Path> {
        let top = file.ancestors().skip(1).find(|folder| {
            let is_a_work_tree_since_removed = || {
                lane::state_dir_of(folder).is_some()
                    || folder
                        .parent()
                        .is_some_and(|parent| parent.ends_with(WORKTREES_OF_CLAUDE_CODE))
            };
            self.0.contains(*folder) || (self.holds(folder) && is_a_work_tree_since_removed())
        })?;
        let inside = file.strip_prefix(top).ok()?;
        (!inside.starts_with(OF_GIT)).then_some(inside)
    }
}

pub fn without_dots(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                found.pop();
            }
            other => found.push(other),
        }
    }
    found
}
