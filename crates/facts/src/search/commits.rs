use std::cell::OnceCell;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::first_look::WorkTree;

const COMMITS: &str = "commit";
const FEWEST_LETTERS: usize = 7;
const OF_THE_FIRST_COMMIT: &str = " (root-commit)";
const EVERY_COMMIT: [&str; 6] = [
    "log",
    "--all",
    "--reflog",
    "--no-show-signature",
    "-z",
    "--format=%H%n%ct%n%s",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

pub struct SaidNothing {
    pub command: String,
    pub began: Timestamp,
    pub ended: Timestamp,
}

pub fn may_commit(command: &str) -> bool {
    command.contains(COMMITS)
}

fn is_an_id(word: &str) -> bool {
    word.len() >= FEWEST_LETTERS && word.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn told_in(output: &str) -> Vec<Commit> {
    told_with_their_branches(output)
        .map(|(_, commit)| commit)
        .collect()
}

pub fn told_with_their_branches(output: &str) -> impl Iterator<Item = (&str, Commit)> {
    output.lines().filter_map(|line| {
        let (branch_and_id, subject) = line.trim().strip_prefix('[')?.split_once("] ")?;
        let (branch, id) = branch_and_id.rsplit_once(' ')?;
        let commit = Commit {
            id: id.to_owned(),
            subject: subject.to_owned(),
        };
        is_an_id(id).then(|| (branch.trim_end_matches(OF_THE_FIRST_COMMIT), commit))
    })
}

struct InGit {
    at: i64,
    commit: Commit,
}

pub struct Repository<'a> {
    root: &'a Path,
    every: OnceCell<Vec<InGit>>,
}

impl<'a> Repository<'a> {
    pub fn at(root: &'a Path) -> Repository<'a> {
        Repository {
            root,
            every: OnceCell::new(),
        }
    }

    fn tree(&self) -> anyhow::Result<WorkTree> {
        WorkTree::around(self.root)
            .with_context(|| format!("{} is in no git checkout", self.root.display()))
    }

    fn read(&self) -> anyhow::Result<Vec<InGit>> {
        let log = self.tree()?.git(&EVERY_COMMIT, None, None)?;
        Ok(String::from_utf8_lossy(&log)
            .split('\0')
            .filter_map(|commit| {
                let mut parts = commit.splitn(3, '\n');
                let (id, at, subject) = (parts.next()?, parts.next()?, parts.next()?);
                Some(InGit {
                    at: at.parse().ok()?,
                    commit: Commit {
                        id: id.to_owned(),
                        subject: subject.to_owned(),
                    },
                })
            })
            .collect())
    }

    fn every(&self) -> &[InGit] {
        self.every.get_or_init(|| {
            self.read().unwrap_or_else(|error| {
                tracing::warn!(
                    name: "search_index.commits_unread",
                    error = format!("{error:#}"),
                    "search_index.commits_unread"
                );
                Vec::new()
            })
        })
    }

    pub fn made_by(&self, call: &SaidNothing, hide: impl Fn(&str) -> String) -> Vec<Commit> {
        self.every()
            .iter()
            .filter(|made| (call.began.as_second()..=call.ended.as_second()).contains(&made.at))
            .map(|made| &made.commit)
            .filter(|commit| {
                !commit.subject.is_empty()
                    && (call.command.contains(&commit.subject)
                        || call.command.contains(&hide(&commit.subject)))
            })
            .cloned()
            .collect()
    }

    pub fn whole_id(&self, named: &str) -> Option<String> {
        let commit = format!("{named}^{{commit}}");
        let id = self
            .tree()
            .ok()?
            .git(
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &commit,
                ],
                None,
                None,
            )
            .ok()?;
        Some(String::from_utf8_lossy(&id).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::told_in;

    #[test]
    fn a_commit_is_read_from_what_git_prints_and_from_no_other_line_in_brackets() {
        let output = "[INFO] ready\n[main (root-commit) 0a1b2c3] Greet [everyone] now\n 1 file changed\n[detached HEAD 1234567] Leave\n[note deadbee]\n";
        let told: Vec<(String, String)> = told_in(output)
            .into_iter()
            .map(|commit| (commit.id, commit.subject))
            .collect();
        let told: Vec<(&str, &str)> = told
            .iter()
            .map(|(id, subject)| (id.as_str(), subject.as_str()))
            .collect();
        assert_eq!(
            told,
            [("0a1b2c3", "Greet [everyone] now"), ("1234567", "Leave")]
        );
    }
}
