use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::kept::Locked;
use crate::path_text::AnyPath;

const LOG_OF_HEAD: &str = "logs/HEAD";
const LOGS_OF_BRANCHES: &str = "logs/refs/heads";
const LINKED: &str = "worktrees";
const POINTS_TO_ITS_TREE: &str = "gitdir";
const GIT: &str = ".git";
const REBASES_UNDER_WAY: [&str; 2] = ["rebase-merge/orig-head", "rebase-apply/orig-head"];
const MOVED_TO_WHAT_WAS_THERE: &str = "fast-forward";
const MERGES_WITH_A_COMMIT: [&str; 2] = ["Merge made by", "In-index merge"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Commits,
    Amends,
    BeginsARebase,
    Replays,
    ReplaysAfterAStop,
    FoldsIntoTheLast,
    EndsARebase,
    BringsNothingNew,
}

impl Act {
    pub fn replays(self) -> bool {
        matches!(
            self,
            Act::Replays | Act::ReplaysAfterAStop | Act::FoldsIntoTheLast
        )
    }

    pub fn makes_a_commit(self) -> bool {
        self.replays() || matches!(self, Act::Commits | Act::Amends)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub from: String,
    pub to: String,
    pub at: Timestamp,
    pub act: Act,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KnownLog {
    path: AnyPath,
    inode: u64,
    bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Logs(Vec<KnownLog>);

#[derive(Debug)]
pub struct NewLine {
    pub line: Line,
    pub log: PathBuf,
    pub may_be_from_before: bool,
}

#[derive(Debug)]
pub struct Rebase {
    pub lines: Vec<Line>,
    pub was_at: Vec<String>,
    pub has_ended: bool,
}

fn act_of(why: &str) -> Act {
    let (act, about) = why.split_once(": ").unwrap_or((why, ""));
    let (words, step) = match act.rsplit_once(" (") {
        Some((words, step)) => (words, step.trim_end_matches(')')),
        None => (act, ""),
    };
    let verb = words.split(' ').next().unwrap_or_default();
    if step == "rebase" || verb == "rebase" || (verb == "pull" && !step.is_empty()) {
        return match step {
            "start" => Act::BeginsARebase,
            "finish" | "abort" => Act::EndsARebase,
            "squash" | "fixup" => Act::FoldsIntoTheLast,
            "pick" | "reword" | "edit" | "merge" => Act::Replays,
            "continue" | "rebase" => Act::ReplaysAfterAStop,
            _ => Act::BringsNothingNew,
        };
    }
    match (verb, step) {
        ("commit", "amend") => Act::Amends,
        ("commit", _) => Act::Commits,
        ("cherry-pick" | "revert" | "am", _) if about != MOVED_TO_WHAT_WAS_THERE => Act::Commits,
        ("merge" | "pull", _)
            if MERGES_WITH_A_COMMIT
                .iter()
                .any(|how| about.starts_with(how)) =>
        {
            Act::Commits
        }
        _ => Act::BringsNothingNew,
    }
}

fn lines_in(log: &[u8]) -> Vec<Line> {
    String::from_utf8_lossy(log)
        .lines()
        .filter_map(|line| {
            let (moved, why) = line.split_once('\t')?;
            let mut ids = moved.split(' ');
            let second = moved.rsplit(' ').nth(1)?.parse().ok()?;
            Some(Line {
                from: ids.next()?.to_owned(),
                to: ids.next()?.to_owned(),
                at: Timestamp::from_second(second).ok()?,
                act: act_of(why),
            })
        })
        .collect()
}

fn unless_gone<T>(path: &Path, read: std::io::Result<T>) -> anyhow::Result<Option<T>> {
    match read {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        read => read
            .map(Some)
            .with_context(|| format!("cannot read {}", path.display())),
    }
}

fn entries_of(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in unless_gone(folder, folder.read_dir())?
        .into_iter()
        .flatten()
    {
        let entry = entry.with_context(|| format!("cannot list {}", folder.display()))?;
        found.push(entry.path());
    }
    Ok(found)
}

fn read_from(log: &Path, byte: u64) -> anyhow::Result<Vec<u8>> {
    let mut content = Vec::new();
    let read = std::fs::File::open(log).and_then(|mut file| {
        file.seek(SeekFrom::Start(byte))?;
        file.read_to_end(&mut content)
    });
    unless_gone(log, read)?;
    Ok(content)
}

fn known_file(repository: &str) -> String {
    format!("logs/{:x}.json", Sha256::digest(repository))
}

impl Logs {
    pub fn now(repository: &str) -> anyhow::Result<Logs> {
        let repository = Path::new(repository);
        let mut found = Vec::new();
        let mut add = |path: PathBuf| -> anyhow::Result<()> {
            if let Some(there) = unless_gone(&path, path.metadata())? {
                found.push(KnownLog {
                    inode: there.ino(),
                    bytes: there.len(),
                    path: AnyPath(path),
                });
            }
            Ok(())
        };
        add(repository.join(LOG_OF_HEAD))?;
        for linked in entries_of(&repository.join(LINKED))? {
            add(linked.join(LOG_OF_HEAD))?;
        }
        let mut folders = vec![repository.join(LOGS_OF_BRANCHES)];
        while let Some(folder) = folders.pop() {
            for path in entries_of(&folder)? {
                if path.is_dir() {
                    folders.push(path);
                } else {
                    add(path)?;
                }
            }
        }
        found.sort_by(|one, other| one.path.0.cmp(&other.path.0));
        Ok(Logs(found))
    }

    pub fn at_the_last_look(locked: &Locked<'_>, repository: &str) -> anyhow::Result<Option<Logs>> {
        locked.read(&known_file(repository))
    }

    pub fn keep(&self, locked: &Locked<'_>, repository: &str) -> anyhow::Result<()> {
        locked.write(&known_file(repository), self)
    }

    pub fn new_lines_since(&self, known: &Logs) -> anyhow::Result<Vec<NewLine>> {
        let mut heads = Vec::new();
        let mut branches = Vec::new();
        for log in &self.0 {
            if known.0.contains(log) {
                continue;
            }
            let then = known.0.iter().find(|then| then.path == log.path);
            let only_grew = then.filter(|then| then.inode == log.inode && then.bytes <= log.bytes);
            let read_already = only_grew.map_or(0, |then| then.bytes);
            let is_of_a_head = is_of_a_head(&log.path.0);
            let is_of_a_new_tree = is_of_a_head && then.is_none();
            let mut content = read_from(&log.path.0, read_already)?;
            content.truncate(usize::try_from(log.bytes - read_already)?);
            let lines = lines_in(&content).into_iter().map(|line| NewLine {
                line,
                log: log.path.0.clone(),
                may_be_from_before: only_grew.is_none() && !is_of_a_new_tree,
            });
            if is_of_a_head {
                heads.extend(lines);
            } else {
                branches.extend(lines);
            }
        }
        heads.extend(branches);
        Ok(heads)
    }
}

pub fn is_of_a_head(log: &Path) -> bool {
    log.ends_with(LOG_OF_HEAD)
        && !log
            .ancestors()
            .any(|above| above.ends_with(LOGS_OF_BRANCHES))
}

fn git_folder_of(log_of_head: &Path) -> Option<&Path> {
    log_of_head.parent()?.parent()
}

pub fn work_tree_of(log: &Path) -> Option<PathBuf> {
    if !is_of_a_head(log) {
        return None;
    }
    let git_folder = git_folder_of(log)?;
    let git = match std::fs::read_to_string(git_folder.join(POINTS_TO_ITS_TREE)) {
        Ok(pointer) => git_folder.join(pointer.trim_end()),
        Err(_) => git_folder.to_path_buf(),
    };
    let is_in_its_tree = git.file_name().is_some_and(|name| name == GIT);
    git.parent().filter(|_| is_in_its_tree)?.canonicalize().ok()
}

pub fn rebases_in(log: &Path, new: &[NewLine]) -> anyhow::Result<Vec<Rebase>> {
    let mut rebases: Vec<Rebase> = Vec::new();
    for line in lines_in(&read_from(log, 0)?) {
        match (line.act, rebases.last_mut()) {
            (Act::BeginsARebase, _) => rebases.push(Rebase {
                was_at: vec![line.from],
                lines: Vec::new(),
                has_ended: false,
            }),
            (Act::EndsARebase, Some(rebase)) if !rebase.has_ended => {
                rebase.has_ended = true;
                let of_its_branch = new.iter().map(|new| &new.line);
                rebase.was_at.extend(
                    of_its_branch
                        .filter(|of_the_branch| {
                            of_the_branch.act == Act::EndsARebase
                                && of_the_branch.to == line.to
                                && of_the_branch.from != line.to
                        })
                        .map(|of_the_branch| of_the_branch.from.clone()),
                );
            }
            (_, Some(rebase)) if !rebase.has_ended => rebase.lines.push(line),
            _ => {}
        }
    }
    if let (Some(rebase), Some(git_folder)) = (rebases.last_mut(), git_folder_of(log)) {
        for under_way in REBASES_UNDER_WAY {
            let path = git_folder.join(under_way);
            let was_at = unless_gone(&path, std::fs::read_to_string(&path))?;
            rebase.was_at.extend(was_at.map(|id| id.trim().to_owned()));
        }
    }
    rebases.retain(|rebase| {
        let mut lines = rebase.lines.iter();
        lines.any(|line| line.act.replays() && new.iter().any(|new| new.line == *line))
    });
    Ok(rebases)
}

#[cfg(test)]
mod tests {
    use super::{Act, act_of};

    #[test]
    fn a_line_of_gits_log_tells_a_commit_made_here_from_one_brought_in() {
        for (act, lines) in [
            (
                Act::Commits,
                &[
                    "commit: fast-forward",
                    "commit (initial): rebase (pick): first",
                    "commit (merge): Merge branch 'a'",
                    "commit (cherry-pick): one",
                    "cherry-pick: one",
                    "revert: Revert \"one\"",
                    "am: one",
                    "merge side: Merge made by the 'ort' strategy.",
                    "pull -q origin main: Merge made by the 'ort' strategy.",
                ][..],
            ),
            (Act::Amends, &["commit (amend): one: two"]),
            (
                Act::Replays,
                &[
                    "rebase (pick): one",
                    "rebase -i (pick): one",
                    "rebase (reword): one",
                    "pull --rebase origin main (pick): one",
                    "pull -q --rebase=merges (pick): one",
                    "pull (pick): one",
                ],
            ),
            (
                Act::ReplaysAfterAStop,
                &["rebase (continue): one", "commit (rebase): one"],
            ),
            (Act::FoldsIntoTheLast, &["rebase (squash): one"]),
            (Act::BeginsARebase, &["rebase (start): checkout main"]),
            (
                Act::EndsARebase,
                &[
                    "rebase (finish): returning to refs/heads/a",
                    "rebase (abort): returning to refs/heads/a",
                ],
            ),
            (
                Act::BringsNothingNew,
                &[
                    "",
                    "pull: Fast-forward",
                    "merge side: Fast-forward",
                    "pull origin main: storing head",
                    "fetch -q . side:a: storing head",
                    "fetch origin a:a: fast-forward",
                    "initial pull",
                    "cherry-pick: fast-forward",
                    "rebase: fast-forward",
                    "rebase (reset): one",
                    "checkout: moving from main to commit",
                    "reset: moving to HEAD~",
                    "branch: Created from HEAD",
                    "clone: from commit: one",
                ],
            ),
        ] {
            for line in lines {
                assert_eq!(act_of(line), act, "{line}");
            }
        }
    }
}
