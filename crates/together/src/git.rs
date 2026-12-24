use std::ffi::OsStr;
use std::io::{ErrorKind, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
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

pub fn status(tree: &WorkTree) -> anyhow::Result<Status> {
    let answer = tree.git(
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ],
        None,
        None,
    )?;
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
            Some(b'?') => 1,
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
    use super::makes_a_commit;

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
