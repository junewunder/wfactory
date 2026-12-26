use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{ErrorKind, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::first_look::WorkTree;

use crate::kept::Locked;
use crate::on_disk::Seen;
use crate::path_text::AnyPath;

const LOG_OF_HEAD: &str = "logs/HEAD";
const HEAD_LINE: &[u8] = b"# branch.oid ";
const NO_COMMIT_YET: &[u8] = b"(initial)";
const FIELDS_BEFORE_A_PATH: usize = 8;
const FIELDS_BEFORE_AN_UNMERGED_PATH: usize = 10;
const MOVES_TO_ANOTHER: [&str; 5] = ["checkout", "clone", "reset", "switch", "branch"];
const REPLAYS: &str = "rebase";
const FAST_FORWARD: &str = "Fast-forward";
const COMMITTED_FILES: [&str; 8] = [
    "diff-tree",
    "-r",
    "-c",
    "--root",
    "--no-commit-id",
    "--name-status",
    "--no-renames",
    "-z",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heads {
    pub log_bytes: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Baseline {
    pub at: i64,
    pub head: Option<String>,
    pub heads: Heads,
    pub files: Vec<KnownFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownFile {
    pub path: AnyPath,
    pub seen: Option<Seen>,
    pub sha256: Option<String>,
}

pub struct Listed {
    pub path: PathBuf,
    pub is_new: bool,
}

pub struct Status {
    pub head: Option<String>,
    pub uncommitted: Vec<Listed>,
}

fn baseline_file(tree: &WorkTree) -> String {
    format!("trees/{:x}.json", Sha256::digest(&tree.top))
}

pub fn baseline_of(locked: &Locked<'_>, tree: &WorkTree) -> anyhow::Result<Option<Baseline>> {
    locked.read(&baseline_file(tree))
}

pub fn keep_baseline(
    locked: &Locked<'_>,
    tree: &WorkTree,
    baseline: &Baseline,
) -> anyhow::Result<()> {
    locked.write(&baseline_file(tree), baseline)
}

fn log_of_head(tree: &WorkTree) -> anyhow::Result<Option<Vec<u8>>> {
    let path = tree.git_folder()?.join(LOG_OF_HEAD);
    match std::fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => read
            .map(Some)
            .with_context(|| format!("cannot read {}", path.display())),
    }
}

impl Heads {
    pub fn of(tree: &WorkTree) -> anyhow::Result<Heads> {
        let path = tree.git_folder()?.join(LOG_OF_HEAD);
        Ok(Heads {
            log_bytes: path
                .metadata()
                .ok()
                .and_then(|log| usize::try_from(log.len()).ok()),
        })
    }
}

fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes.strip_suffix(b"/").unwrap_or(bytes)))
}

const STATUS: [&str; 7] = [
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--no-renames",
    "--untracked-files=all",
    "--ignore-submodules=dirty",
];

pub fn status(tree: &WorkTree) -> anyhow::Result<Status> {
    status_as_asked(tree, &STATUS)
}

fn status_as_asked(tree: &WorkTree, asked: &[&str]) -> anyhow::Result<Status> {
    let answer = tree.git(asked, None, None)?;
    let mut status = Status {
        head: None,
        uncommitted: Vec::new(),
    };
    for entry in answer.split(|byte| *byte == 0) {
        if let Some(head) = entry.strip_prefix(HEAD_LINE) {
            status.head =
                (head != NO_COMMIT_YET).then(|| String::from_utf8_lossy(head).into_owned());
            continue;
        }
        let before_the_path = match entry.first() {
            Some(b'1') => FIELDS_BEFORE_A_PATH,
            Some(b'u') => FIELDS_BEFORE_AN_UNMERGED_PATH,
            Some(b'?' | b'!') => 1,
            _ => continue,
        };
        let mut fields = entry.splitn(before_the_path + 1, |byte| *byte == b' ');
        let letters = fields.nth(1).unwrap_or_default();
        let path = if before_the_path == 1 {
            Some(letters)
        } else {
            fields.nth(before_the_path - 2)
        };
        let path = path.filter(|path| !path.is_empty()).with_context(|| {
            let entry = String::from_utf8_lossy(entry);
            format!("cannot read git's status line {entry:?}")
        })?;
        status.uncommitted.push(Listed {
            path: path_from(path),
            is_new: before_the_path == 1 || letters.contains(&b'A'),
        });
    }
    Ok(status)
}

pub struct Since<'a> {
    pub log_bytes: Option<usize>,
    pub head: Option<&'a str>,
}

pub fn committed_here(
    tree: &WorkTree,
    since: &Since<'_>,
    head: Option<&str>,
) -> anyhow::Result<Vec<Listed>> {
    let answer = match log_of_head(tree)? {
        Some(log) => {
            let added = log
                .get(since.log_bytes.unwrap_or_default()..)
                .unwrap_or_default();
            let made = commits_made_in(added);
            if made.is_empty() {
                return Ok(Vec::new());
            }
            files_of(tree, &made)?
        }
        None => match (since.head, head) {
            (then, now) if then == now => return Ok(Vec::new()),
            (_, None) => return Ok(Vec::new()),
            (Some(then), Some(now)) => {
                let mut asked = COMMITTED_FILES.to_vec();
                asked.extend([then, now]);
                tree.git(&asked, None, None)?
            }
            (None, Some(now)) => files_of(tree, &[now.to_owned()])?,
        },
    };
    let mut parts = answer
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut listed = Vec::new();
    while let Some((letters, path)) = parts.next().zip(parts.next()) {
        listed.push(Listed {
            path: path_from(path),
            is_new: letters.contains(&b'A'),
        });
    }
    Ok(listed)
}

const COMMITS_WITH_FILES: [&str; 6] = [
    "log",
    "-m",
    "-z",
    "--no-renames",
    "--no-show-signature",
    "--name-only",
];
const BEFORE_A_COMMITS_TIME: &str = "//";

pub struct StillUncommitted {
    path: PathBuf,
    a_commit_took_it_at: Option<i64>,
}

impl StillUncommitted {
    pub fn holds(&self, path: &Path, changed_at: Timestamp) -> bool {
        self.path == path
            && self
                .a_commit_took_it_at
                .is_none_or(|second| second < changed_at.as_second())
    }
}

pub fn uncommitted_among(
    tree: &WorkTree,
    files: &BTreeSet<&Path>,
    changed_since: Timestamp,
) -> anyhow::Result<Vec<StillUncommitted>> {
    let named: Vec<&str> = files.iter().filter_map(|file| file.to_str()).collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut asked = STATUS.to_vec();
    asked.extend(["--ignored", "--"]);
    asked.extend(&named);
    let status = status_as_asked(tree, &asked)?;
    let is_listed = |file: &Path| {
        let mut listed = status.uncommitted.iter();
        listed.any(|listed| file.starts_with(&listed.path))
    };
    let mut still: Vec<StillUncommitted> = named
        .iter()
        .map(Path::new)
        .filter(|file| is_listed(file))
        .map(|file| StillUncommitted {
            path: file.to_path_buf(),
            a_commit_took_it_at: None,
        })
        .collect();
    if status.head.is_none() || still.is_empty() {
        return Ok(still);
    }
    let format = format!("--format={BEFORE_A_COMMITS_TIME}%ct");
    let since = format!("--max-age={}", changed_since.as_second());
    let mut asked = COMMITS_WITH_FILES.to_vec();
    asked.extend([format.as_str(), &since, "HEAD", "--"]);
    asked.extend(&named);
    let answer = tree.git(&asked, None, None)?;
    let mut committed_at = None;
    for part in answer
        .split(|byte| *byte == 0)
        .map(<[u8]>::trim_ascii_start)
    {
        if let Some(second) = part.strip_prefix(BEFORE_A_COMMITS_TIME.as_bytes()) {
            let second = String::from_utf8_lossy(second);
            let unread = || format!("cannot read git's time of a commit {second:?}");
            committed_at = Some(second.trim().parse().with_context(unread)?);
        } else if let Some(file) = still
            .iter_mut()
            .find(|file| file.path.as_os_str().as_bytes() == part)
        {
            file.a_commit_took_it_at = file.a_commit_took_it_at.max(committed_at);
        }
    }
    Ok(still)
}

fn files_of(tree: &WorkTree, commits: &[String]) -> anyhow::Result<Vec<u8>> {
    let mut input = tempfile::tempfile().context("cannot make a file of commits for git")?;
    input
        .write_all(format!("{}\n", commits.join("\n")).as_bytes())
        .and_then(|()| input.rewind())
        .context("cannot write the commits for git")?;
    let mut asked = COMMITTED_FILES.to_vec();
    asked.push("--stdin");
    tree.git(&asked, None, Some(input))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub at: Timestamp,
    pub subject: String,
}

const AMENDS: &str = "commit (amend)";

pub fn commits_made(tree: &WorkTree) -> anyhow::Result<Option<Vec<Commit>>> {
    Ok(log_of_head(tree)?.map(|log| commits_that_stand_in(&log)))
}

fn commits_that_stand_in(log: &[u8]) -> Vec<Commit> {
    let mut made: Vec<Commit> = Vec::new();
    for line in String::from_utf8_lossy(log).lines() {
        let Some((moved, why)) = line.split_once('\t') else {
            continue;
        };
        let mut ids = moved.split(' ');
        let (Some(before), Some(id)) = (ids.next(), ids.next()) else {
            continue;
        };
        let second = moved
            .rsplit(' ')
            .nth(1)
            .and_then(|second| second.parse().ok())
            .and_then(|second| Timestamp::from_second(second).ok());
        let Some(at) = second.filter(|_| makes_a_commit(why)) else {
            continue;
        };
        let (act, subject) = why.split_once(": ").unwrap_or((why, ""));
        if act == AMENDS {
            made.retain(|known| known.id != before);
        }
        if !made.iter().any(|known| known.id == id) {
            made.push(Commit {
                id: id.to_owned(),
                at,
                subject: subject.to_owned(),
            });
        }
    }
    made
}

pub fn uncommitted(tree: &WorkTree) -> anyhow::Result<Vec<PathBuf>> {
    let status = status(tree)?;
    Ok(status
        .uncommitted
        .into_iter()
        .map(|listed| tree.folder().join(listed.path))
        .collect())
}

fn commits_made_in(log: &[u8]) -> Vec<String> {
    let mut made = Vec::new();
    for line in String::from_utf8_lossy(log).lines() {
        let Some((moved, why)) = line.split_once('\t') else {
            continue;
        };
        if let Some(commit) = moved.split(' ').nth(1)
            && makes_a_commit(why)
            && !made.iter().any(|known| known == commit)
        {
            made.push(commit.to_owned());
        }
    }
    made
}

fn makes_a_commit(why: &str) -> bool {
    let (act, about) = why.split_once(": ").unwrap_or((why, ""));
    let verb = act.split(' ').next().unwrap_or_default();
    let is_forwarded = matches!(verb, "merge" | "pull") && about == FAST_FORWARD;
    !MOVES_TO_ANOTHER.contains(&verb) && !act.contains(REPLAYS) && !is_forwarded
}

pub fn is_in(tree: &WorkTree, work_tree: &str) -> bool {
    tree.folder() == Path::new(work_tree)
}

#[cfg(test)]
mod tests {
    use super::{commits_that_stand_in, makes_a_commit};

    #[test]
    fn a_commit_that_was_amended_no_longer_stands_and_the_new_one_does() {
        let log = "0 a1 A B <a@b> 100 +0000\tcommit (initial): first\n\
                   a1 b2 A B <a@b> 200 +0100\tcommit: secnd\n\
                   b2 c3 A B <a@b> 300 +0100\tcommit (amend): second: again\n\
                   c3 a1 A B <a@b> 400 +0100\tcheckout: moving from main to a1\n";
        let stand: Vec<(String, i64, String)> = commits_that_stand_in(log.as_bytes())
            .into_iter()
            .map(|made| (made.id, made.at.as_second(), made.subject))
            .collect();
        let made = |id: &str, at, subject: &str| (id.to_owned(), at, subject.to_owned());
        assert_eq!(
            stand,
            [made("a1", 100, "first"), made("c3", 300, "second: again")]
        );
    }

    #[test]
    fn only_a_commit_made_here_counts_and_not_one_head_only_moved_to() {
        for made in [
            "commit: Fast-forward the clock",
            "commit (initial): first",
            "commit (amend): reset: again",
            "commit (merge): Merge branch 'a'",
            "cherry-pick: one",
            "revert: Revert \"one\"",
            "merge side: Merge made by the 'ort' strategy.",
        ] {
            assert!(makes_a_commit(made), "{made}");
        }
        for moved in [
            "checkout: moving from main to side",
            "reset: moving to HEAD~",
            "merge side: Fast-forward",
            "pull: Fast-forward",
            "pull --rebase (pick): one",
            "rebase (pick): one",
            "rebase (finish): returning to refs/heads/main",
        ] {
            assert!(!makes_a_commit(moved), "{moved}");
        }
    }
}
