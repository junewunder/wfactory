use std::collections::{HashMap, HashSet};

use anyhow::Context;
use jiff::Timestamp;
use wf::first_look::WorkTree;

use crate::rework::patches::title;

const FORMAT: &str = "--format=%x00%H%x00%P%x00%at%x00%ct%x00%s%x00%b%x00";
const FIELDS: usize = 7;
const ASKED_AT_ONCE: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub authored: Timestamp,
    pub committed: Timestamp,
    pub subject: String,
    pub title: String,
    pub files: Vec<String>,
}

pub struct Step {
    pub commit: String,
    pub brought: Vec<String>,
}

pub struct History {
    pub commits: HashMap<String, Commit>,
    pub steps: Vec<Step>,
    pub is_cut_short: bool,
}

fn commits_in(log: &[u8]) -> anyhow::Result<Vec<Commit>> {
    let log = String::from_utf8_lossy(log);
    let mut fields = log.split('\0').skip(1);
    let mut commits = Vec::new();
    while let Some(id) = fields.next() {
        let rest: Vec<&str> = fields.by_ref().take(FIELDS - 1).collect();
        let [parents, authored, committed, subject, body, files] = rest[..] else {
            anyhow::bail!("git's log ends inside what it says of the commit {id}");
        };
        let at = |second: &str| -> anyhow::Result<Timestamp> {
            let second = second
                .parse()
                .with_context(|| format!("cannot read git's date {second:?}"))?;
            Ok(Timestamp::from_second(second)?)
        };
        commits.push(Commit {
            id: id.to_owned(),
            parents: parents.split_whitespace().map(str::to_owned).collect(),
            authored: at(authored)?,
            committed: at(committed)?,
            subject: subject.to_owned(),
            title: title(subject, body),
            files: files
                .lines()
                .filter(|file| !file.is_empty())
                .map(str::to_owned)
                .collect(),
        });
    }
    Ok(commits)
}

fn log(tree: &WorkTree, asked: &[&str]) -> anyhow::Result<Vec<Commit>> {
    let mut args = vec![
        "-c",
        "log.showRoot=true",
        "-c",
        "core.quotePath=false",
        "log",
        "--diff-merges=first-parent",
        "--name-only",
        "--no-renames",
        "--ignore-submodules=all",
        "--no-relative",
        "--no-ext-diff",
        "--no-color",
        "--no-show-signature",
        "--encoding=UTF-8",
        FORMAT,
    ];
    args.extend(asked);
    commits_in(&tree.git(&args, None, None)?)
}

fn oldest_landed_since(dates: &str, since: Timestamp) -> anyhow::Result<Option<usize>> {
    let mut oldest = None;
    for (nth, second) in dates.lines().enumerate() {
        let second: i64 = second
            .parse()
            .with_context(|| format!("cannot read git's date {second:?}"))?;
        if second >= since.as_second() {
            oldest = Some(nth);
        }
    }
    Ok(oldest)
}

impl History {
    pub fn since(tree: &WorkTree, tip: &str, since: Timestamp) -> anyhow::Result<History> {
        let git = |args: &[&str]| {
            let answer = tree.git(args, None, None)?;
            anyhow::Ok(String::from_utf8_lossy(&answer).into_owned())
        };
        let is_shallow = git(&["rev-parse", "--is-shallow-repository"])?.trim() == "true";
        let dates = git(&[
            "log",
            "--first-parent",
            "--no-show-signature",
            "--format=%ct",
            tip,
            "--",
        ])?;
        let Some(oldest) = oldest_landed_since(&dates, since)? else {
            return Ok(History {
                commits: HashMap::new(),
                steps: Vec::new(),
                is_cut_short: is_shallow && dates.lines().count() == 0,
            });
        };
        let has_one_before = dates.lines().count() > oldest + 1;
        let before = format!("^{tip}~{}", oldest + 1);
        let mut asked = vec![tip];
        if has_one_before {
            asked.push(&before);
        }
        asked.push("--");
        let mut commits: HashMap<String, Commit> = log(tree, &asked)?
            .into_iter()
            .map(|commit| (commit.id.clone(), commit))
            .collect();
        let mut line = Vec::new();
        let mut next = Some(git(&["rev-parse", tip])?.trim().to_owned());
        while let Some(commit) = next.and_then(|id| commits.get(&id)) {
            line.push(commit.id.clone());
            next = commit.parents.first().cloned();
        }
        let mut taken: HashSet<String> = line.iter().cloned().collect();
        let mut steps: Vec<Step> = Vec::new();
        for id in line.into_iter().rev() {
            let mut unread: Vec<&String> = commits[&id].parents.iter().skip(1).collect();
            let mut brought = Vec::new();
            while let Some(commit) = unread.pop().and_then(|id| commits.get(id)) {
                if taken.insert(commit.id.clone()) {
                    brought.push(commit.id.clone());
                    unread.extend(&commit.parents);
                }
            }
            steps.push(Step {
                commit: id,
                brought,
            });
        }
        let is_cut_short = is_shallow && !has_one_before;
        if is_shallow {
            for commit in commits.values_mut() {
                if commit.parents.is_empty() {
                    commit.files.clear();
                }
            }
        }
        Ok(History {
            commits,
            steps,
            is_cut_short,
        })
    }

    pub fn also_read(&mut self, tree: &WorkTree, ids: &[&str]) -> anyhow::Result<()> {
        let unread: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| !self.commits.contains_key(*id))
            .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .collect();
        for some in unread.chunks(ASKED_AT_ONCE) {
            let mut asked = vec!["--no-walk=unsorted", "--ignore-missing"];
            asked.extend(some);
            asked.push("--");
            for commit in log(tree, &asked)? {
                self.commits.insert(commit.id.clone(), commit);
            }
        }
        Ok(())
    }
}
