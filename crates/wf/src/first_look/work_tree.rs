use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, bail};
use jiff::Timestamp;

use super::content::path_in;
use super::record::path_of;
use crate::start::git::changes_nothing_in;

const GIT: &str = ".git";
const POINTS_TO: &str = "gitdir:";
const SHARED_WITH: &str = "commondir";
const LINKED: &str = "worktrees";
const INDEX: &str = "index";
const HEAD: &str = "HEAD";
const LOG_OF_HEAD: &str = "logs/HEAD";
const NOT_THERE: i32 = 1;
const IGNORED: &[u8] = b"!!";
const NEW_BLOB_FIELD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkTree {
    pub top: String,
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Committed {
    Blob(String),
    Deletion,
}

#[derive(Debug, Default)]
pub(super) struct Uncommitted {
    changed: BTreeSet<PathBuf>,
    ignored: BTreeSet<PathBuf>,
}

impl Uncommitted {
    pub(super) fn holds(&self, place: &Path) -> bool {
        let is_listed = |path: &Path| self.changed.contains(path) || self.ignored.contains(path);
        let next = self.changed.range(place.to_path_buf()..).next();
        place.ancestors().any(is_listed) || next.is_some_and(|path| path.starts_with(place))
    }
}

pub(super) fn has_linked_trees(repository: &str) -> bool {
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

fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|there| there.is_dir())
}

pub(crate) fn git_folder_of(top: &Path) -> Option<PathBuf> {
    let git = top.join(GIT);
    if git.is_dir() {
        return Some(git);
    }
    let pointer = std::fs::read_to_string(&git).ok()?;
    Some(top.join(pointer.strip_prefix(POINTS_TO)?.trim()))
}

pub(crate) fn repository_of(top: &Path) -> Option<PathBuf> {
    let own = git_folder_of(top)?;
    let shared = std::fs::read_to_string(own.join(SHARED_WITH))
        .map_or_else(|_| own.clone(), |shared| own.join(shared.trim()));
    shared.canonicalize().ok()
}

fn written_at(file: &Path) -> anyhow::Result<Option<Timestamp>> {
    let unread = || format!("cannot read when {} was written", file.display());
    match file.metadata().and_then(|there| there.modified()) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        written => {
            let written = written.with_context(unread)?;
            Ok(Some(Timestamp::try_from(written).with_context(unread)?))
        }
    }
}

fn unread_line(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    format!("cannot read git's line about a commit {line:?}")
}

fn second_in(line: &[u8]) -> anyhow::Result<i64> {
    let unread = || unread_line(line);
    std::str::from_utf8(line)
        .with_context(unread)?
        .parse()
        .with_context(unread)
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

    pub fn git_folder(&self) -> anyhow::Result<PathBuf> {
        git_folder_of(self.folder())
            .with_context(|| format!("cannot find the git folder of {}", self.top))
    }

    pub(super) fn index_or_head_is_written_since(&self, since: Timestamp) -> anyhow::Result<bool> {
        let git_folder = self.git_folder()?;
        for name in [INDEX, HEAD] {
            if written_at(&git_folder.join(name))?.is_some_and(|written| written >= since) {
                return Ok(true);
            }
        }
        match written_at(&git_folder.join(LOG_OF_HEAD))? {
            Some(written) => Ok(written >= since),
            None => self.head_is_committed_since(since),
        }
    }

    fn head_is_committed_since(&self, since: Timestamp) -> anyhow::Result<bool> {
        let Some(head) = self.head()? else {
            return Ok(false);
        };
        let answer = self.git(&["log", "-1", "--format=%ct", &head], None, None)?;
        Ok(second_in(answer.trim_ascii())? >= since.as_second())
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

    pub(super) fn head(&self) -> anyhow::Result<Option<String>> {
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

    pub(super) fn status(&self) -> anyhow::Result<Vec<Vec<u8>>> {
        self.status_with(&[], None)
    }

    pub(super) fn uncommitted(&self, only: Option<&Path>) -> anyhow::Result<Uncommitted> {
        let mut uncommitted = Uncommitted::default();
        for entry in self.status_with(&["--ignored=matching"], only)? {
            let path = path_of(path_in(&entry)?);
            if entry.starts_with(IGNORED) {
                uncommitted.ignored.insert(path);
            } else {
                uncommitted.changed.insert(path);
            }
        }
        Ok(uncommitted)
    }

    fn status_with(&self, more: &[&str], path: Option<&Path>) -> anyhow::Result<Vec<Vec<u8>>> {
        let mut asked = vec![
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
        ];
        asked.extend(more);
        let answer = self.git(&asked, path, None)?;
        Ok(answer
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    pub(super) fn committed_since(
        &self,
        head_then: Option<&str>,
        since: Timestamp,
        only: Option<&Path>,
    ) -> anyhow::Result<BTreeMap<PathBuf, Vec<Committed>>> {
        let head = self.head()?;
        if head.is_none() || head.as_deref() == head_then {
            return Ok(BTreeMap::new());
        }
        let known_then = head_then.map(|then| format!("^{then}"));
        let mut asked = vec![
            "log",
            "--format=%ct",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--full-history",
            "-m",
            "HEAD",
        ];
        asked.extend(known_then.as_deref());
        let answer = self.git(&asked, only, None)?;
        let mut parts = answer.split(|byte| *byte == 0);
        let mut committed: BTreeMap<PathBuf, Vec<Committed>> = BTreeMap::new();
        let mut is_made_since = false;
        while let Some(part) = parts.next() {
            let line = part.trim_ascii_start();
            if line.is_empty() {
                continue;
            }
            if !line.starts_with(b":") {
                is_made_since = second_in(line)? >= since.as_second();
                continue;
            }
            let (blob, path) = line
                .split(|byte| *byte == b' ')
                .nth(NEW_BLOB_FIELD)
                .zip(parts.next())
                .with_context(|| unread_line(line))?;
            if !is_made_since {
                continue;
            }
            let is_deleted = blob.iter().all(|digit| *digit == b'0');
            committed
                .entry(path_of(path))
                .or_default()
                .push(if is_deleted {
                    Committed::Deletion
                } else {
                    Committed::Blob(String::from_utf8_lossy(blob).into_owned())
                });
        }
        Ok(committed)
    }

    pub(super) fn place(&self, path: &[u8]) -> PathBuf {
        self.folder().join(OsStr::from_bytes(path))
    }
}
