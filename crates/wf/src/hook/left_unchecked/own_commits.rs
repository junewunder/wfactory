use std::collections::{BTreeSet, HashMap};
use std::io::{Seek, Write};

use anyhow::Context;
use store::Store;

use super::own_calls::OwnCalls;
use crate::first_look::WorkTree;
use crate::first_look::work_tree::HeadMove;
use crate::hook::Event;

const COMMIT_AND_AUTHOR: &str = "--format=//%H %at %ae %an";
const STARTS_A_COMMIT: &str = "//";
const MERGE_HEAD: &str = "MERGE_HEAD";

#[derive(Debug, Default)]
pub struct OwnCommits {
    authored: BTreeSet<String>,
    paths: BTreeSet<String>,
}

struct Listed {
    commit: String,
    authored: String,
    path: String,
}

impl OwnCommits {
    pub fn made_in(
        trees: &[WorkTree],
        event: &Event,
        own: &OwnCalls,
        store: &Store,
    ) -> anyhow::Result<OwnCommits> {
        let mut made = OwnCommits::default();
        for tree in trees {
            let app = event.app.to_string();
            let look = tracker::first_look(store.sql()?, &app, &event.session, &tree.top)?;
            let (Some(look), Some(log)) = (look, tree.log_of_head()?) else {
                continue;
            };
            let log = String::from_utf8_lossy(&log);
            let since = look.looked_at.as_second();
            let moves: Vec<HeadMove<'_>> = HeadMove::all_in(&log)
                .filter(|moved| moved.second >= since && is_committed_here(moved.why))
                .collect();
            let committed_at: HashMap<&str, i64> =
                moves.iter().map(|moved| (moved.to, moved.second)).collect();
            for put in put_by(tree, &moves)? {
                let Some(second) = committed_at.get(put.commit.as_str()) else {
                    continue;
                };
                if own.wrote_before_a_commit(&tree.folder().join(&put.path), *second) {
                    made.authored.insert(put.authored);
                    made.paths.insert(put.path);
                }
            }
        }
        Ok(made)
    }

    pub fn put_here(
        &self,
        tree: &WorkTree,
        checked_out: &[String],
        since: &str,
    ) -> anyhow::Result<BTreeSet<String>> {
        if self.paths.is_empty() {
            return Ok(BTreeSet::new());
        }
        let known = format!("^{since}");
        let mut asked = vec![
            "log",
            "-c",
            "--name-only",
            "--no-renames",
            "-z",
            COMMIT_AND_AUTHOR,
        ];
        asked.extend(checked_out.iter().map(String::as_str));
        asked.push(&known);
        let listed = listed_in(&tree.git(&asked, None, None)?);
        Ok(listed
            .into_iter()
            .filter(|put| self.authored.contains(&put.authored) && self.paths.contains(&put.path))
            .map(|put| put.path)
            .collect())
    }
}

fn is_committed_here(why: &str) -> bool {
    let (act, _) = why.split_once(": ").unwrap_or((why, ""));
    let verb = act.split(' ').next().unwrap_or_default();
    ["commit", "revert"].contains(&verb) || act.ends_with("(continue)")
}

fn put_by(tree: &WorkTree, moves: &[HeadMove<'_>]) -> anyhow::Result<Vec<Listed>> {
    if moves.is_empty() {
        return Ok(Vec::new());
    }
    let mut asked = tempfile::tempfile().context("cannot make a file of commits for git")?;
    for moved in moves {
        if moved.from.bytes().all(|digit| digit == b'0') {
            writeln!(asked, "{}", moved.to)?;
        } else {
            writeln!(asked, "{} {}", moved.to, moved.from)?;
        }
    }
    asked.rewind()?;
    let args = [
        "diff-tree",
        "--stdin",
        "-r",
        "--root",
        "--name-only",
        "--no-renames",
        "-z",
        COMMIT_AND_AUTHOR,
    ];
    Ok(listed_in(&tree.git(&args, None, Some(asked))?))
}

fn listed_in(answer: &[u8]) -> Vec<Listed> {
    let (mut commit, mut authored) = (String::new(), String::new());
    let mut listed = Vec::new();
    for part in answer.split(|byte| *byte == 0) {
        let part = String::from_utf8_lossy(part);
        let part = part.trim_start_matches('\n');
        let path = match part.strip_prefix(STARTS_A_COMMIT) {
            Some(begun) => {
                let (about, path) = begun.split_once('\n').unwrap_or((begun, ""));
                let (id, who_and_when) = about.split_once(' ').unwrap_or((about, ""));
                id.clone_into(&mut commit);
                who_and_when.clone_into(&mut authored);
                path
            }
            None => part,
        };
        if !path.is_empty() {
            listed.push(Listed {
                commit: commit.clone(),
                authored: authored.clone(),
                path: path.to_owned(),
            });
        }
    }
    listed
}

pub fn commits_checked_out(tree: &WorkTree) -> anyhow::Result<Vec<String>> {
    let merged = std::fs::read_to_string(tree.git_folder()?.join(MERGE_HEAD)).unwrap_or_default();
    let head = tree.head()?;
    Ok(head
        .into_iter()
        .chain(merged.lines().map(str::to_owned))
        .collect())
}

pub fn differing(tree: &WorkTree, from: &str, to: &str) -> anyhow::Result<BTreeSet<String>> {
    let args = [
        "diff-tree",
        "-r",
        "--name-only",
        "--no-renames",
        "-z",
        from,
        to,
    ];
    let answer = tree.git(&args, None, None)?;
    Ok(answer
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}
