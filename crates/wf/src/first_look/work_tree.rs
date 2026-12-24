use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, bail};
use jiff::Timestamp;

use crate::start::git::changes_nothing_in;

const GIT: &str = ".git";
const POINTS_TO: &str = "gitdir:";
const SHARED_WITH: &str = "commondir";
const LINKED: &str = "worktrees";
const NOT_THERE: i32 = 1;
const NEW_BLOB_FIELD: usize = 3;
const HOLDS_WORK_ASIDE: [&str; 3] = ["rebase-merge", "rebase-apply", "MERGE_AUTOSTASH"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkTree {
    pub top: String,
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub id: String,
    pub path: Vec<u8>,
    pub blob: Option<String>,
}

impl Committed {
    pub fn holds(&self, blob: &str) -> bool {
        self.blob.as_deref() == Some(blob)
    }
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

fn paths_in(answer: &[u8]) -> HashSet<Vec<u8>> {
    answer
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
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

    pub fn commits_since(
        &self,
        head_then: Option<&str>,
        place: &Path,
    ) -> anyhow::Result<Vec<Committed>> {
        let now = self.head()?.into_iter().collect();
        self.commits_of(&now, head_then, place)
    }

    pub fn heads_since(&self, since: Timestamp) -> anyhow::Result<BTreeSet<String>> {
        if self.head()?.is_none() {
            return Ok(BTreeSet::new());
        }
        let moves = self.git(
            &["log", "-g", "--date=unix", "--format=%H %gd", "HEAD", "--"],
            None,
            None,
        )?;
        let mut heads = BTreeSet::new();
        for line in String::from_utf8_lossy(&moves).lines() {
            let (head, second) = line
                .split_once(" HEAD@{")
                .and_then(|(head, at)| Some((head, at.strip_suffix('}')?.parse::<i64>().ok()?)))
                .with_context(|| format!("cannot read when HEAD moved: {line:?}"))?;
            if second >= since.as_second() {
                heads.insert(head.to_owned());
            }
        }
        Ok(heads)
    }

    pub fn commits_of(
        &self,
        heads: &BTreeSet<String>,
        head_then: Option<&str>,
        place: &Path,
    ) -> anyhow::Result<Vec<Committed>> {
        if heads.iter().all(|head| Some(head.as_str()) == head_then) {
            return Ok(Vec::new());
        }
        let known_then = head_then.map(|then| format!("^{then}"));
        let mut asked = vec![
            "log",
            "--format=%H",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--full-history",
            "-m",
        ];
        asked.extend(heads.iter().map(String::as_str));
        asked.extend(known_then.as_deref());
        let answer = self.git(&asked, Some(place), None)?;
        let mut parts = answer.split(|byte| *byte == 0);
        let mut commits = Vec::new();
        let mut id = String::new();
        while let Some(part) = parts.next() {
            let change = part.trim_ascii_start();
            if change.is_empty() {
                continue;
            }
            if !change.starts_with(b":") {
                id = String::from_utf8_lossy(change).into_owned();
                continue;
            }
            let read = change
                .split(|byte| *byte == b' ')
                .nth(NEW_BLOB_FIELD)
                .zip(parts.next());
            let (blob, path) = read.with_context(|| {
                let change = String::from_utf8_lossy(change);
                format!("cannot read git's line about a commit {change:?}")
            })?;
            let is_deleted = blob.iter().all(|digit| *digit == b'0');
            commits.push(Committed {
                id: id.clone(),
                path: path.to_vec(),
                blob: (!is_deleted).then(|| String::from_utf8_lossy(blob).into_owned()),
            });
        }
        Ok(commits)
    }

    pub fn is_on_a_branch(&self, commit: &str) -> anyhow::Result<bool> {
        let holds_it = self.git(
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "--contains",
                commit,
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
            None,
            None,
        )?;
        Ok(!holds_it.is_empty())
    }

    pub fn in_head(&self, place: &Path) -> anyhow::Result<HashSet<Vec<u8>>> {
        if self.head()?.is_none() {
            return Ok(HashSet::new());
        }
        let answer = self.git(
            &["ls-tree", "-r", "-z", "--name-only", "HEAD"],
            Some(place),
            None,
        )?;
        Ok(paths_in(&answer))
    }

    pub fn committed_differently(
        &self,
        then: Option<&str>,
        now: &str,
    ) -> anyhow::Result<HashSet<Vec<u8>>> {
        let answer = match then {
            Some(then) => self.git(
                &[
                    "diff-tree",
                    "-r",
                    "-z",
                    "--name-only",
                    "--no-renames",
                    then,
                    now,
                ],
                None,
                None,
            )?,
            None => self.git(&["ls-tree", "-r", "-z", "--name-only", now], None, None)?,
        };
        Ok(paths_in(&answer))
    }

    pub fn may_hold_work_aside(&self, since: Timestamp) -> anyhow::Result<bool> {
        let mut asked = vec!["rev-parse"];
        for place in HOLDS_WORK_ASIDE {
            asked.extend(["--git-path", place]);
        }
        let places = self.git(&asked, None, None)?;
        let is_under_way = places
            .split(|byte| *byte == b'\n')
            .filter(|place| !place.is_empty())
            .any(|place| self.place(place).exists());
        if is_under_way {
            return Ok(true);
        }
        let stashed = self.git(&["stash", "list", "--format=%ct"], None, None)?;
        String::from_utf8_lossy(&stashed)
            .lines()
            .try_fold(false, |found, second| {
                let second: i64 = second
                    .parse()
                    .with_context(|| format!("cannot read when a stash was made: {second:?}"))?;
                Ok(found || second >= since.as_second())
            })
    }

    pub fn place(&self, path: &[u8]) -> PathBuf {
        self.folder().join(OsStr::from_bytes(path))
    }
}
