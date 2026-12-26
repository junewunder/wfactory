use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, bail};
use jiff::Timestamp;

use super::content::{Listed, path_in};
use super::record::path_of;
use crate::start::git::changes_nothing_in;

const GIT: &str = ".git";
const POINTS_TO: &str = "gitdir:";
const SHARED_WITH: &str = "commondir";
const LINKED: &str = "worktrees";
const INDEX: &str = "index";
const HEAD: &str = "HEAD";
const LOG_OF_HEAD: &str = "logs/HEAD";
const MOVES_TO_ANOTHER: [&str; 5] = ["checkout", "clone", "reset", "switch", "branch"];
const FAST_FORWARD: &str = "Fast-forward";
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

pub(crate) struct Made<'a> {
    pub since: Timestamp,
    pub until: Timestamp,
    pub after: Option<&'a str>,
    pub head_then: Option<&'a str>,
}

pub(crate) struct HeadMove<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub second: i64,
    pub why: &'a str,
}

impl HeadMove<'_> {
    pub(crate) fn all_in(log_of_head: &str) -> impl Iterator<Item = HeadMove<'_>> {
        log_of_head.lines().filter_map(|line| {
            let (moved, why) = line.split_once('\t')?;
            let mut commits = moved.split(' ');
            Some(HeadMove {
                from: commits.next()?,
                to: commits.next()?,
                second: moved.rsplit(' ').nth(1)?.parse().ok()?,
                why,
            })
        })
    }
}

impl Made<'_> {
    fn here(&self, log_of_head: &str) -> BTreeSet<String> {
        let within = self.since.as_second()..=self.until.as_second();
        HeadMove::all_in(log_of_head)
            .filter(|moved| within.contains(&moved.second) && makes_a_commit(moved.why))
            .map(|moved| moved.to.to_owned())
            .collect()
    }
}

fn makes_a_commit(why: &str) -> bool {
    let (act, about) = why.split_once(": ").unwrap_or((why, ""));
    let verb = act.split(' ').next().unwrap_or_default();
    let only_begins_or_ends = ["(start)", "(finish)", "(abort)"]
        .iter()
        .any(|part| act.ends_with(part));
    !MOVES_TO_ANOTHER.contains(&verb) && !only_begins_or_ends && about != FAST_FORWARD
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
        Component::Normal(_) => os::where_it_is_even_if_a_link(path),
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
        return os::has_checkout(top).then_some(git);
    }
    let pointer = std::fs::read_to_string(&git).ok()?;
    Some(top.join(pointer.strip_prefix(POINTS_TO)?.trim()))
}

pub(crate) fn is_in_no_repository(folder: &Path) -> bool {
    let holds_none = |folder: &Path| matches!(os::try_has_checkout(folder), Ok(false));
    folder
        .canonicalize()
        .is_ok_and(|real| real.ancestors().all(holds_none))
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
        let top = real.ancestors().find(|folder| os::has_checkout(folder))?;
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

    pub fn tracked(&self) -> anyhow::Result<BTreeSet<PathBuf>> {
        let listed = self.git(&["ls-files", "-z", "--cached"], None, None)?;
        Ok(listed
            .split(|byte| *byte == 0)
            .filter(|file| !file.is_empty())
            .map(path_of)
            .collect())
    }

    pub fn added_at(&self, file: &Path) -> anyhow::Result<Option<Timestamp>> {
        if self.head()?.is_none() {
            return Ok(None);
        }
        let asked = [
            "log",
            "-1",
            "--diff-filter=A",
            "--no-renames",
            "--format=%ct",
            "HEAD",
        ];
        let answer = self.git(&asked, Some(file), None)?;
        let line = answer.trim_ascii();
        if line.is_empty() {
            return Ok(None);
        }
        Ok(Some(Timestamp::from_second(second_in(line)?)?))
    }

    pub(crate) fn head(&self) -> anyhow::Result<Option<String>> {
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

    pub(super) fn status(&self, listed: Listed) -> anyhow::Result<Vec<Vec<u8>>> {
        match listed {
            Listed::UntrackedFolders => self.status_with(&[], None),
            Listed::EachFile => self.status_with(&["--untracked-files=all"], None),
        }
    }

    pub(crate) fn paths_uncommitted(&self, listed: Listed) -> anyhow::Result<BTreeSet<PathBuf>> {
        self.status(listed)?
            .iter()
            .map(|entry| path_in(entry).map(path_of))
            .collect()
    }

    pub(crate) fn commits_on_no_remote(&self, made: &Made<'_>) -> anyhow::Result<usize> {
        if self.head()?.is_none() || self.git(&["remote"], None, None)?.is_empty() {
            return Ok(0);
        }
        let log = self.log_of_head()?;
        let since = format!("--max-age={}", made.since.as_second());
        let mut asked = vec!["rev-list", "--ignore-missing", &since];
        match (&log, made.head_then) {
            (Some(_), _) => asked.extend(["HEAD", "--branches"]),
            (None, Some(head_then)) => asked.push(head_then),
            (None, None) => return Ok(0),
        }
        asked.push("--not");
        asked.extend(made.after);
        asked.push("--remotes");
        let answer = self.git(&asked, None, None)?;
        let answer = String::from_utf8_lossy(&answer);
        let unpushed: BTreeSet<&str> = answer.lines().collect();
        Ok(match log {
            None => unpushed.len(),
            Some(log) => made
                .here(&String::from_utf8_lossy(&log))
                .iter()
                .filter(|commit| unpushed.contains(commit.as_str()))
                .count(),
        })
    }

    pub(crate) fn log_of_head(&self) -> anyhow::Result<Option<Vec<u8>>> {
        let file = self.git_folder()?.join(LOG_OF_HEAD);
        match std::fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            read => read
                .map(Some)
                .with_context(|| format!("cannot read {}", file.display())),
        }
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

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{Made, WorkTree, is_in_no_repository};

    #[test]
    fn an_empty_git_directory_does_not_start_a_checkout_or_hide_one_above_it() {
        let held = tempfile::tempdir().unwrap();
        let top = held.path().canonicalize().unwrap();
        let nested = top.join("scratch");
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        assert!(
            is_in_no_repository(&nested),
            "ignore empty .git folders left by a sandbox"
        );
        assert_eq!(WorkTree::around(&nested), None);
        std::fs::create_dir(top.join(".git")).unwrap();
        std::fs::write(top.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(WorkTree::around(&nested).unwrap().folder(), top);
        assert!(!is_in_no_repository(&nested));
    }

    #[test]
    fn only_a_commit_made_within_the_time_is_read_from_the_log_of_head() {
        let log = "0 a A B <a@b> 99 +0000\tcommit (initial): before\n\
                   a b A B <a@b> 100 +0100\tcommit: first: again\n\
                   b c A B <a@b> 101 +0000\tcheckout: moving from main to side\n\
                   c d A B <a@b> 102 +0000\trebase (start): checkout origin/main\n\
                   d e A B <a@b> 103 +0000\trebase (pick): moved\n\
                   e f A B <a@b> 104 +0000\trebase (finish): returning to refs/heads/side\n\
                   f g A B <a@b> 105 +0000\tpull: Fast-forward\n\
                   g h A B <a@b> 106 +0000\tcommit (merge): Fast-forward the clock\n\
                   h i A B <a@b> 107 +0000\tcommit: after\n";
        let at = |second| Timestamp::from_second(second).unwrap();
        let made = Made {
            since: at(100),
            until: at(106),
            after: None,
            head_then: None,
        };
        assert_eq!(
            made.here(log).into_iter().collect::<Vec<_>>(),
            ["b", "e", "h"]
        );
    }
}
