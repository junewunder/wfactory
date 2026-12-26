use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use lane::{ToolError, TreesHeld};

use crate::host::plain_git::{GIT, HEADS};
use crate::text::one_line;

struct ListedTree {
    path: PathBuf,
    on: Option<Vec<u8>>,
}

pub struct WorkTrees(Vec<ListedTree>);

fn names(listed: &[u8]) -> impl Iterator<Item = String> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

impl WorkTrees {
    pub fn listed(_: &TreesHeld, root: &Path) -> Result<WorkTrees, ToolError> {
        let listed = GIT.bytes(root, &["worktree", "list", "--porcelain", "-z"], None)?;
        let mut trees: Vec<ListedTree> = Vec::new();
        for field in listed.split(|byte| *byte == 0) {
            if let Some(path) = field.strip_prefix(b"worktree ") {
                trees.push(ListedTree {
                    path: PathBuf::from(OsStr::from_bytes(path)),
                    on: None,
                });
            } else if let (Some(on), Some(tree)) =
                (field.strip_prefix(b"branch "), trees.last_mut())
            {
                tree.on = Some(on.to_vec());
            }
        }
        Ok(WorkTrees(trees))
    }

    pub fn main(&self) -> anyhow::Result<&Path> {
        let first = self.0.first().context("git lists no work tree here")?;
        Ok(&first.path)
    }

    pub fn holding(&self, branch: &str) -> anyhow::Result<Option<&Path>> {
        let named = format!("{HEADS}{branch}");
        let holding: Vec<&Path> = self
            .0
            .iter()
            .filter(|tree| tree.on.as_deref() == Some(named.as_bytes()) && tree.path.exists())
            .map(|tree| tree.path.as_path())
            .collect();
        match holding.as_slice() {
            [] => Ok(None),
            [only] => Ok(Some(only)),
            several => {
                let named: Vec<String> = several.iter().map(|tree| shown(tree)).collect();
                bail!(
                    "{branch} is checked out in several work trees, {}, and a merge would leave all but one of them behind: switch the others to another branch",
                    named.join(", ")
                )
            }
        }
    }
}

fn shown(tree: &Path) -> String {
    tree.display().to_string()
}

pub fn not_committed(tree: &Path) -> Result<BTreeSet<String>, ToolError> {
    let args = [
        "status",
        "--porcelain",
        "--no-renames",
        "--untracked-files=all",
        "-z",
    ];
    let listed = GIT.bytes(tree, &args, None)?;
    Ok(names(&listed)
        .filter_map(|line| line.get(3..).map(str::to_owned))
        .collect())
}

fn changed(tree: &Path, from: &str, to: &str, only: &str) -> Result<Vec<String>, ToolError> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-renames",
        only,
        from,
        to,
    ];
    Ok(names(&GIT.bytes(tree, &args, None)?).collect())
}

pub fn in_the_way(tree: &Path, from: &str, to: &str) -> Result<Vec<String>, ToolError> {
    let not_committed = not_committed(tree)?;
    let mut found: BTreeSet<String> = changed(tree, from, to, "--diff-filter=ACDMRTUXB")?
        .into_iter()
        .filter(|path| not_committed.contains(path))
        .collect();
    let added = changed(tree, from, to, "--diff-filter=A")?;
    found.extend(
        added
            .into_iter()
            .filter(|path| tree.join(path).symlink_metadata().is_ok()),
    );
    Ok(found.into_iter().map(|path| one_line(&path)).collect())
}
