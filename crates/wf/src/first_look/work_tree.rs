use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, bail};
use tracker::{Content, FoundChanged};

use crate::start::git::changes_nothing_in;

const GIT: &str = ".git";
const POINTS_TO: &str = "gitdir:";
const SHARED_WITH: &str = "commondir";
const LINKED: &str = "worktrees";
const NOT_THERE: i32 = 1;
const NEW_BLOB_FIELD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkTree {
    pub top: String,
    pub repository: String,
}

pub fn has_linked_trees(repository: &str) -> bool {
    Path::new(repository).join(LINKED).is_dir()
}

pub fn holding(path: &Path) -> Option<(WorkTree, PathBuf)> {
    let real = match path.components().next_back()? {
        Component::Normal(name) => {
            let (parent, below) = path.ancestors().skip(1).find_map(|folder| {
                let below = path.parent()?.strip_prefix(folder).ok()?;
                Some((folder.canonicalize().ok()?, below))
            })?;
            let climbs = below.components().any(|part| part == Component::ParentDir);
            if climbs {
                return None;
            }
            parent.join(below).join(name)
        }
        _ => path.canonicalize().ok()?,
    };
    let tree = tree_that_lists(&real)?;
    let place = real.strip_prefix(&tree.top).ok()?.to_path_buf();
    Some((tree, place))
}

fn tree_that_lists(real: &Path) -> Option<WorkTree> {
    let above = real.parent().and_then(WorkTree::around);
    if !is_folder(real) {
        return above;
    }
    let own = WorkTree::around(real)?;
    let is_another_repository = |above: &WorkTree| above.repository != own.repository;
    match above {
        Some(above) if own.folder() == real && is_another_repository(&above) => Some(above),
        _ => Some(own),
    }
}

pub fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|there| there.is_dir())
}

fn repository_of(top: &Path) -> Option<PathBuf> {
    let git = top.join(GIT);
    if git.is_dir() {
        return git.canonicalize().ok();
    }
    let pointer = std::fs::read_to_string(&git).ok()?;
    let own = top.join(pointer.strip_prefix(POINTS_TO)?.trim());
    let shared = std::fs::read_to_string(own.join(SHARED_WITH))
        .map_or_else(|_| own.clone(), |shared| own.join(shared.trim()));
    shared.canonicalize().ok()
}

impl WorkTree {
    pub fn around(path: &Path) -> Option<WorkTree> {
        let real = path
            .ancestors()
            .find_map(|folder| folder.canonicalize().ok())?;
        let top = real.ancestors().find(|folder| folder.join(GIT).exists())?;
        Some(WorkTree {
            top: top.to_str()?.to_owned(),
            repository: repository_of(top)?.to_str()?.to_owned(),
        })
    }

    pub fn folder(&self) -> &Path {
        Path::new(&self.top)
    }

    pub fn git(
        &self,
        args: &[&str],
        path: Option<&Path>,
        input: Option<File>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut command = changes_nothing_in(self.folder());
        command.arg("--literal-pathspecs").args(args);
        if let Some(path) = path {
            command.arg("--").arg(path);
        }
        let asked = args.join(" ");
        let output = command
            .stdin(input.map_or_else(Stdio::null, Stdio::from))
            .output()
            .with_context(|| format!("cannot run git {asked} in {}", self.top))?;
        if !output.status.success() {
            bail!(
                "git {asked} in {} failed with {}: {}",
                self.top,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }

    pub fn head(&self) -> anyhow::Result<Option<String>> {
        let output = changes_nothing_in(self.folder())
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("cannot run git in {}", self.top))?;
        if output.status.code() == Some(NOT_THERE) {
            return Ok(None);
        }
        if !output.status.success() {
            bail!(
                "git cannot tell which commit is checked out in {}: {}",
                self.top,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ))
    }

    pub fn status(&self, path: Option<&Path>) -> anyhow::Result<Vec<Vec<u8>>> {
        let answer = self.git(
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=normal",
                "--ignore-submodules=dirty",
            ],
            path,
            None,
        )?;
        Ok(answer
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    pub fn is_uncommitted(&self, place: &Path) -> anyhow::Result<bool> {
        Ok(!self.status(Some(place))?.is_empty())
    }

    pub fn committed_since(
        &self,
        head_then: Option<&str>,
        place: &Path,
        found: &FoundChanged,
    ) -> anyhow::Result<bool> {
        let head_now = self.head()?;
        if head_now.is_none() || head_now.as_deref() == head_then {
            return Ok(false);
        }
        let range = head_then.map_or_else(|| String::from("HEAD"), |then| format!("{then}..HEAD"));
        let commits = self.git(
            &[
                "log",
                "--format=",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "--full-history",
                "-m",
                &range,
            ],
            Some(place),
            None,
        )?;
        let mut blobs = commits
            .split(|byte| *byte == b'\n')
            .filter(|line| line.starts_with(b":"))
            .filter_map(|line| line.split(|byte| *byte == b' ').nth(NEW_BLOB_FIELD));
        Ok(match &found.content {
            Content::Deleted => blobs.any(|blob| blob.iter().all(|digit| *digit == b'0')),
            Content::Blob(kept) => blobs.any(|blob| blob == kept.as_bytes()),
            Content::NotHashed => false,
        })
    }

    pub fn place(&self, path: &[u8]) -> PathBuf {
        self.folder().join(OsStr::from_bytes(path))
    }
}
