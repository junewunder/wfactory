use std::collections::{BTreeSet, HashMap};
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
use crate::note::Content;
use crate::on_disk::Seen;
use crate::path_text::AnyPath;

pub const AUTHOR_AND_SUBJECT: &str = "%an%x1f%ae%x1f%at%x1f%s";
const BEGINS_A_COMMIT: u8 = 1;
pub const BETWEEN_PARTS: char = '\u{1f}';
const LOG_OF_HEAD: &str = "logs/HEAD";
const HEAD_LINE: &[u8] = b"# branch.oid ";
const NO_COMMIT_YET: &[u8] = b"(initial)";
const FIELDS_BEFORE_A_PATH: usize = 8;
const FIELDS_BEFORE_AN_UNMERGED_PATH: usize = 10;
const MOVES_TO_ANOTHER: [&str; 5] = ["checkout", "clone", "reset", "switch", "branch"];
const REPLAYS: &str = "rebase";
const FAST_FORWARD: &str = "Fast-forward";
const COMMITTED_FILES: &[&str] = &[
    "diff-tree",
    "-r",
    "-c",
    "--root",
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

#[derive(Clone)]
pub struct Listed {
    pub path: PathBuf,
    pub is_new: bool,
}

#[derive(Default)]
pub struct CommittedHere {
    pub commits: Vec<Commit>,
    pub files: Vec<Listed>,
}

#[derive(Default)]
pub struct CommitsRead(HashMap<String, CommitRead>);

pub struct CommitRead {
    pub author_and_subject: String,
    pub files: Vec<Listed>,
}

pub struct Status {
    pub head: Option<String>,
    pub uncommitted: Vec<Listed>,
    pub ignored: Vec<PathBuf>,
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

pub fn log_of_head(tree: &WorkTree) -> anyhow::Result<Option<Vec<u8>>> {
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

pub fn path_from(bytes: &[u8]) -> PathBuf {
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

pub fn status_at_start(tree: &WorkTree) -> anyhow::Result<Status> {
    let mut asked = STATUS.to_vec();
    asked.push("--ignored=matching");
    status_as_asked(tree, &asked)
}

fn status_as_asked(tree: &WorkTree, asked: &[&str]) -> anyhow::Result<Status> {
    let answer = tree.git(asked, None, None)?;
    let mut status = Status {
        head: None,
        uncommitted: Vec::new(),
        ignored: Vec::new(),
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
        if entry.starts_with(b"!") {
            status.ignored.push(path_from(path));
            continue;
        }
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

#[derive(Default)]
pub struct MadeHere {
    commits: Vec<Commit>,
    ids: Vec<String>,
    between: Option<(String, String)>,
}

impl MadeHere {
    pub fn since(
        tree: &WorkTree,
        since: &Since<'_>,
        head: Option<&str>,
    ) -> anyhow::Result<MadeHere> {
        let Some(log) = log_of_head(tree)? else {
            let head = head.filter(|_| since.head != head);
            return Ok(match (since.head, head) {
                (_, None) => MadeHere::default(),
                (Some(then), Some(now)) => MadeHere {
                    between: Some((then.to_owned(), now.to_owned())),
                    ..MadeHere::default()
                },
                (None, Some(now)) => MadeHere {
                    ids: vec![now.to_owned()],
                    ..MadeHere::default()
                },
            });
        };
        let added = log
            .get(since.log_bytes.unwrap_or_default()..)
            .unwrap_or_default();
        Ok(MadeHere {
            commits: commits_that_stand_in(added),
            ids: commits_made_in(added),
            between: None,
        })
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().map(String::as_str)
    }

    pub fn with_files(self, tree: &WorkTree, read: &CommitsRead) -> anyhow::Result<CommittedHere> {
        let files = match &self.between {
            Some((then, now)) => {
                let mut asked = COMMITTED_FILES.to_vec();
                asked.extend([then.as_str(), now]);
                files_between(&tree.git(&asked, None, None)?)
            }
            None => {
                let commits = self.ids.iter().filter_map(|id| read.get(id));
                commits.flat_map(|commit| &commit.files).cloned().collect()
            }
        };
        Ok(CommittedHere {
            commits: self.commits,
            files,
        })
    }
}

fn listed<'a>(status: &[u8], rest: &mut impl Iterator<Item = &'a [u8]>) -> Option<Listed> {
    Some(Listed {
        path: path_from(rest.next()?),
        is_new: status.contains(&b'A'),
    })
}

fn files_between(answer: &[u8]) -> Vec<Listed> {
    let mut parts = answer
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty());
    let mut files = Vec::new();
    while let Some(status) = parts.next() {
        files.extend(listed(status, &mut parts));
    }
    files
}

impl CommitsRead {
    pub fn of(tree: &WorkTree, commits: &BTreeSet<&str>) -> anyhow::Result<CommitsRead> {
        if commits.is_empty() {
            return Ok(CommitsRead::default());
        }
        let commits: Vec<&str> = commits.iter().copied().collect();
        Ok(CommitsRead::in_the_answer(&files_of(tree, &commits)?))
    }

    pub fn get(&self, commit: &str) -> Option<&CommitRead> {
        self.0.get(commit)
    }

    fn in_the_answer(answer: &[u8]) -> CommitsRead {
        let mut parts = answer
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty());
        let mut read = CommitsRead::default();
        let mut last = None;
        while let Some(part) = parts.next() {
            if let Some(head) = part.strip_prefix(&[BEGINS_A_COMMIT]) {
                let head = String::from_utf8_lossy(head);
                let Some((id, author_and_subject)) = head.split_once(BETWEEN_PARTS) else {
                    continue;
                };
                let commit = CommitRead {
                    author_and_subject: author_and_subject.to_owned(),
                    files: Vec::new(),
                };
                read.0.insert(id.to_owned(), commit);
                last = Some(id.to_owned());
            } else if let Some(listed) = listed(part, &mut parts)
                && let Some(commit) = last.as_ref().and_then(|last| read.0.get_mut(last))
            {
                commit.files.push(listed);
            }
        }
        read
    }
}

pub fn files_committed_in(tree: &WorkTree, commits: &[Commit]) -> anyhow::Result<Vec<PathBuf>> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let ids = commits.iter().map(|commit| commit.id.as_str()).collect();
    let read = CommitsRead::of(tree, &ids)?.0.into_values();
    Ok(read
        .flat_map(|commit| commit.files)
        .map(|listed| listed.path)
        .collect())
}

const COMMITS_WITH_FILES: [&str; 8] = [
    "log",
    "--diff-merges=first-parent",
    "-z",
    "--raw",
    "--no-abbrev",
    "--no-renames",
    "--no-show-signature",
    "--format=//%H %ct %at",
];
const BEFORE_A_COMMIT: &[u8] = b"//";
const OF_A_SUBMODULE: &[u8] = b"160000";
const NOT_THERE: &[u8] = b"000000";

pub struct FileOfACommit {
    pub commit: String,
    pub committed_at: i64,
    pub authored_at: i64,
    pub path: PathBuf,
    blob: Blob,
}

enum Blob {
    Gone,
    Submodule,
    Named(String),
}

pub struct StillUncommitted {
    pub path: PathBuf,
    pub commits: Vec<FileOfACommit>,
}

impl FileOfACommit {
    pub fn content(&self, tree: &WorkTree) -> anyhow::Result<Content> {
        let id = match &self.blob {
            Blob::Gone => return Ok(Content::Deleted),
            Blob::Submodule => return Ok(Content::NotRead),
            Blob::Named(id) => id,
        };
        let path = format!("--path={}", self.path.display());
        let content = tree.git(&["cat-file", "--filters", &path, id], None, None)?;
        Ok(Content::Sha256(format!("{:x}", Sha256::digest(content))))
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
        let listed = status.uncommitted.iter().map(|listed| &listed.path);
        listed
            .chain(&status.ignored)
            .any(|path| file.starts_with(path))
    };
    let mut still: Vec<StillUncommitted> = named
        .iter()
        .map(Path::new)
        .filter(|file| is_listed(file))
        .map(|file| StillUncommitted {
            path: file.to_path_buf(),
            commits: Vec::new(),
        })
        .collect();
    if status.head.is_none() || still.is_empty() {
        return Ok(still);
    }
    for commit in commits_that_changed(tree, "HEAD", &named, changed_since.as_second())? {
        if let Some(file) = still.iter_mut().find(|file| file.path == commit.path) {
            file.commits.push(commit);
        }
    }
    Ok(still)
}

pub fn commits_that_changed(
    tree: &WorkTree,
    from: &str,
    files: &[&str],
    since_second: i64,
) -> anyhow::Result<Vec<FileOfACommit>> {
    let since = format!("--max-age={since_second}");
    let mut asked = COMMITS_WITH_FILES.to_vec();
    asked.extend([&since, from, "--"]);
    asked.extend(files);
    files_of_commits(&tree.git(&asked, None, None)?)
}

fn files_of_commits(answer: &[u8]) -> anyhow::Result<Vec<FileOfACommit>> {
    let mut files = Vec::new();
    let mut commit: Option<(String, i64, i64)> = None;
    let mut parts = answer.split(|byte| *byte == 0);
    while let Some(part) = parts.next() {
        let part = part.trim_ascii_start();
        let unread = || {
            let part = String::from_utf8_lossy(part);
            format!("cannot read git's line on a commit {part:?}")
        };
        if let Some(line) = part.strip_prefix(BEFORE_A_COMMIT) {
            let line = String::from_utf8_lossy(line);
            let mut words = line.trim().split(' ');
            let mut word = || words.next().with_context(unread);
            commit = Some((
                word()?.to_owned(),
                word()?.parse().with_context(unread)?,
                word()?.parse().with_context(unread)?,
            ));
        } else if let Some(line) = part.strip_prefix(b":") {
            let mut fields = line.split(|byte| *byte == b' ').skip(1);
            let (mode, blob) = fields.next().zip(fields.nth(1)).with_context(unread)?;
            let path = parts.next().with_context(unread)?;
            let (commit, committed_at, authored_at) = commit.clone().with_context(unread)?;
            files.push(FileOfACommit {
                commit,
                committed_at,
                authored_at,
                path: path_from(path),
                blob: match mode {
                    NOT_THERE => Blob::Gone,
                    OF_A_SUBMODULE => Blob::Submodule,
                    _ => Blob::Named(String::from_utf8_lossy(blob).into_owned()),
                },
            });
        }
    }
    Ok(files)
}

fn files_of(tree: &WorkTree, commits: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut input = tempfile::tempfile().context("cannot make a file of commits for git")?;
    input
        .write_all(format!("{}\n", commits.join("\n")).as_bytes())
        .and_then(|()| input.rewind())
        .context("cannot write the commits for git")?;
    let format = format!("--format=%x01%H%x1f{AUTHOR_AND_SUBJECT}");
    let mut asked = COMMITTED_FILES.to_vec();
    asked.extend(["--always", &format, "--stdin"]);
    tree.git(&asked, None, Some(input))
}

pub fn kept_when_rewritten(author_and_subject: &str) -> String {
    format!("{:x}", Sha256::digest(author_and_subject))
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

pub struct Moved {
    pub to: String,
    pub at: Timestamp,
}

fn moves_in(log: &[u8]) -> impl Iterator<Item = (usize, Moved, String)> {
    let mut from_byte = 0;
    log.split_inclusive(|byte| *byte == b'\n')
        .filter_map(move |line| {
            let begins = from_byte;
            from_byte += line.len();
            let line = String::from_utf8_lossy(line);
            let (moved, why) = line.trim_end().split_once('\t')?;
            let second = moved.rsplit(' ').nth(1)?.parse().ok()?;
            let moved = Moved {
                to: moved.split(' ').nth(1)?.to_owned(),
                at: Timestamp::from_second(second).ok()?,
            };
            Some((begins, moved, why.to_owned()))
        })
}

pub fn moves_of_head(tree: &WorkTree) -> anyhow::Result<Vec<Moved>> {
    let log = log_of_head(tree)?.unwrap_or_default();
    Ok(moves_in(&log).map(|(_, moved, _)| moved).collect())
}

pub fn last_commit_of(tree: &WorkTree, path: &Path) -> anyhow::Result<Option<Timestamp>> {
    let answer = tree.git(&["log", "-1", "--format=%ct"], Some(path), None)?;
    let second = String::from_utf8_lossy(&answer);
    if second.trim().is_empty() {
        return Ok(None);
    }
    second
        .trim()
        .parse()
        .ok()
        .and_then(|second| Timestamp::from_second(second).ok())
        .map(Some)
        .with_context(|| format!("cannot read when {} was committed", path.display()))
}

pub fn branch(tree: &WorkTree) -> anyhow::Result<Option<String>> {
    let answer = tree.git(&["branch", "--show-current"], None, None)?;
    let name = String::from_utf8_lossy(&answer).trim().to_owned();
    Ok((!name.is_empty()).then_some(name))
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
