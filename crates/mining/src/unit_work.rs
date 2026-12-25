use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, bail};
use lane::{MERGED_ALREADY_STEP, PULL_REQUEST_MERGE_STEP};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use store::Store;
use wf::{Unit, UnitId, UnitState};

use crate::added_lines::{ADDED_LINES_FORMAT, AddedLine, added_lines};

const BINARY_IF_NUL_WITHIN: usize = 8000;

pub fn is_in_flight(unit: &Unit) -> bool {
    matches!(
        unit.state,
        UnitState::Claimed
            | UnitState::Parking
            | UnitState::Dropping
            | UnitState::Requeueing
            | UnitState::Waiting
            | UnitState::ReadyToLand
            | UnitState::Landing
            | UnitState::Recalling
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedUnit {
    pub title: String,
    pub unit: UnitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unread {
    #[serde(flatten)]
    pub unit: NamedUnit,
    pub why: String,
}

impl NamedUnit {
    pub fn of(unit: &Unit) -> NamedUnit {
        NamedUnit {
            title: unit.title.clone(),
            unit: unit.id,
        }
    }

    pub fn human(&self) -> String {
        format!("{} (unit {})", self.title, self.unit)
    }
}

impl Unread {
    pub fn human(&self) -> String {
        format!(
            "Not compared: {}, since its changes could not be read: {}",
            self.unit.human(),
            self.why
        )
    }
}

pub struct Checkout {
    root: PathBuf,
    state_dir: PathBuf,
    remote: String,
    tip: String,
}

struct Work {
    dir: PathBuf,
    head: String,
    default_branch: String,
    merging: Option<String>,
    uncommitted: bool,
}

struct MergeInto {
    work_before: String,
    merged: String,
}

impl Checkout {
    pub fn at(root: &Path, state_dir: &Path) -> anyhow::Result<Checkout> {
        let repo = lane::Repo::new(root);
        let tracking = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
        let tip = commit_at(root, &tracking)?.with_context(|| {
            format!(
                "{tracking} is not in {}: run git fetch {}",
                root.display(),
                repo.remote
            )
        })?;
        Ok(Checkout {
            root: repo.root,
            state_dir: std::path::absolute(state_dir)?,
            remote: repo.remote,
            tip,
        })
    }

    pub fn files_at_tip(&self) -> anyhow::Result<BTreeSet<String>> {
        files(
            &self.root,
            &[
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                "--full-tree",
                &self.tip,
            ],
        )
    }

    pub fn changed_by(&self, store: &Store, unit: &Unit) -> anyhow::Result<BTreeSet<String>> {
        let Some(work) = self.work_of(store, unit)? else {
            return Ok(BTreeSet::new());
        };
        let untracked = work.untracked()?;
        let starts = self.starts_of(unit, &work)?;
        in_every(&starts, |start| {
            let mut changed = files(
                &work.dir,
                &work.diff_since(start, &["--name-only", "--no-renames", "-z"]),
            )?;
            changed.extend(untracked.iter().cloned());
            Ok(changed)
        })
    }

    pub fn changed_on_fetched(&self, branch: &str) -> anyhow::Result<BTreeSet<String>> {
        let fetched = format!("refs/remotes/{}/{branch}", self.remote);
        let head = commit_at(&self.root, &fetched)?.with_context(|| {
            format!(
                "{fetched} is not in {}: run git fetch {}",
                self.root.display(),
                self.remote
            )
        })?;
        let work = self.committed(head, self.tip.clone());
        let start = self.met_the_default_branch(&work)?;
        files(
            &work.dir,
            &work.diff_since(&start, &["--name-only", "--no-renames", "-z"]),
        )
    }

    pub fn added_by(&self, store: &Store, unit: &Unit) -> anyhow::Result<Vec<Vec<AddedLine>>> {
        let Some(work) = self.work_of(store, unit)? else {
            return Ok(Vec::new());
        };
        let untracked = work.untracked_lines()?;
        let mut now = added_since_every(&work, &self.starts_of(unit, &work)?)?;
        now.extend(untracked);
        let mut stages = vec![now];
        for merge in self.merges_into(unit, &work)? {
            let before = Work {
                dir: self.root.clone(),
                head: merge.work_before,
                default_branch: merge.merged,
                merging: None,
                uncommitted: false,
            };
            stages.push(added_since_every(&before, &self.starts_of(unit, &before)?)?);
        }
        Ok(stages)
    }

    fn work_of(&self, store: &Store, unit: &Unit) -> anyhow::Result<Option<Work>> {
        if unit.state == UnitState::Done
            && let Some(landed) = self.landed(store, unit)?
        {
            return Ok(Some(landed));
        }
        let tree = lane::work_tree(&self.state_dir, unit.id, unit.attempt);
        if is_work_tree(&tree) {
            return Ok(Some(Work {
                head: commit_at(&tree, "HEAD")?.context("its work tree has no commit")?,
                default_branch: self.tip.clone(),
                merging: commit_at(&tree, "MERGE_HEAD")?,
                uncommitted: true,
                dir: tree,
            }));
        }
        let branch = lane::unit_branch(store, unit.id)?;
        for name in [
            lane::candidate_ref(unit.id, unit.attempt),
            format!("refs/heads/{branch}"),
            format!("refs/remotes/{}/{branch}", self.remote),
        ] {
            if let Some(head) = commit_at(&self.root, &name)? {
                return Ok(Some(self.committed(head, self.tip.clone())));
            }
        }
        Ok(None)
    }

    fn committed(&self, head: String, default_branch: String) -> Work {
        Work {
            dir: self.root.clone(),
            head,
            default_branch,
            merging: None,
            uncommitted: false,
        }
    }

    fn landed(&self, store: &Store, unit: &Unit) -> anyhow::Result<Option<Work>> {
        let conn = store.sql()?;
        let Some(landed) = tracker::landed_commit(conn, unit.id)? else {
            return Ok(None);
        };
        if commit_at(&self.root, &landed)?.is_none() {
            bail!(
                "the commit it landed as, {landed}, is not in {}: run git fetch {}",
                self.root.display(),
                self.remote
            );
        }
        let (pushed_onto, merged_head): (Option<String>, Option<String>) = conn.query_row(
            "SELECT
               (SELECT json_extract(input, '$.onto') FROM effect
                WHERE unit = ?1 AND kind = 'push' AND json_extract(input, '$.commit') = ?2
                ORDER BY id DESC LIMIT 1),
               (SELECT json_extract(input, '$.head') FROM effect
                WHERE unit = ?1 AND kind IN (?3, ?4) AND result IS NOT NULL
                ORDER BY id DESC LIMIT 1)",
            params![
                unit.id.0,
                landed,
                PULL_REQUEST_MERGE_STEP,
                MERGED_ALREADY_STEP
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if let Some(onto) = pushed_onto {
            return Ok(Some(self.committed(landed, onto)));
        }
        let mut parents = parents_of(&self.root, &landed)?.into_iter();
        let default_branch = parents
            .next()
            .with_context(|| format!("the commit it landed as, {landed}, has no parent"))?;
        let head = match (parents.next(), merged_head) {
            (Some(merged), _) => merged,
            (None, Some(head)) => commit_at(&self.root, &head)?.unwrap_or(landed),
            (None, None) => landed,
        };
        Ok(Some(self.committed(head, default_branch)))
    }

    fn started_from(&self, unit: &Unit) -> anyhow::Result<Option<String>> {
        if let Some(start) = commit_at(&self.root, &lane::start_ref(unit.id))? {
            return Ok(Some(start));
        }
        match &unit.starts_from {
            Some(start) => commit_at(&self.root, start),
            None => Ok(None),
        }
    }

    fn met_the_default_branch(&self, work: &Work) -> anyhow::Result<String> {
        let met = git(
            &self.root,
            &["merge-base", &work.default_branch, &work.head],
        )?;
        Ok(met.trim().to_owned())
    }

    fn starts_of(&self, unit: &Unit, work: &Work) -> anyhow::Result<Vec<String>> {
        let mut starts = vec![self.met_the_default_branch(work)?];
        starts.extend(self.started_from(unit)?);
        starts.extend(work.merging.clone());
        Ok(starts)
    }

    fn merges_into(&self, unit: &Unit, work: &Work) -> anyhow::Result<Vec<MergeInto>> {
        let mut asked = vec![
            String::from("rev-list"),
            String::from("--first-parent"),
            String::from("--merges"),
            String::from("--parents"),
            work.head.clone(),
            format!("^{}", work.default_branch),
        ];
        asked.extend(self.started_from(unit)?.map(|start| format!("^{start}")));
        let asked: Vec<&str> = asked.iter().map(String::as_str).collect();
        let mut merges: Vec<MergeInto> = git(&self.root, &asked)?
            .lines()
            .filter_map(|line| {
                let mut commits = line.split(' ').skip(1).map(String::from);
                Some(MergeInto {
                    work_before: commits.next()?,
                    merged: commits.next()?,
                })
            })
            .collect();
        merges.extend(work.merging.clone().map(|merged| MergeInto {
            work_before: work.head.clone(),
            merged,
        }));
        Ok(merges)
    }
}

impl Work {
    fn diff_since<'a>(&'a self, start: &'a str, shown_as: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec!["-c", "core.quotePath=false", "diff"];
        args.extend(shown_as);
        args.push(start);
        if !self.uncommitted {
            args.push(&self.head);
        }
        args.push("--");
        args
    }

    fn added_since(&self, start: &str) -> anyhow::Result<Vec<AddedLine>> {
        let mut shown_as = vec![
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--diff-algorithm=histogram",
        ];
        shown_as.extend(ADDED_LINES_FORMAT);
        let patch = git(&self.dir, &self.diff_since(start, &shown_as))?;
        added_lines(&patch).map_err(anyhow::Error::msg)
    }

    fn untracked(&self) -> anyhow::Result<BTreeSet<String>> {
        if !self.uncommitted {
            return Ok(BTreeSet::new());
        }
        files(
            &self.dir,
            &["ls-files", "-z", "--others", "--exclude-standard"],
        )
    }

    fn untracked_lines(&self) -> anyhow::Result<Vec<AddedLine>> {
        let mut added = Vec::new();
        for path in self.untracked()? {
            let file = self.dir.join(&path);
            if !file.symlink_metadata().is_ok_and(|found| found.is_file()) {
                continue;
            }
            let content =
                std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
            if content.iter().take(BINARY_IF_NUL_WITHIN).any(|b| *b == 0) {
                continue;
            }
            added.extend(
                String::from_utf8_lossy(&content)
                    .lines()
                    .zip(1..)
                    .map(|(text, line)| AddedLine {
                        path: path.clone(),
                        line,
                        text: text.to_owned(),
                    }),
            );
        }
        Ok(added)
    }
}

fn added_since_every(work: &Work, starts: &[String]) -> anyhow::Result<Vec<AddedLine>> {
    let added = starts
        .iter()
        .map(|start| work.added_since(start))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let Some((first, others)) = added.split_first() else {
        return Ok(Vec::new());
    };
    let others: Vec<BTreeSet<(&str, usize)>> = others
        .iter()
        .map(|added| {
            added
                .iter()
                .map(|line| (line.path.as_str(), line.line))
                .collect()
        })
        .collect();
    Ok(first
        .iter()
        .filter(|line| {
            others
                .iter()
                .all(|added| added.contains(&(line.path.as_str(), line.line)))
        })
        .cloned()
        .collect())
}

fn in_every(
    starts: &[String],
    changed_since: impl Fn(&str) -> anyhow::Result<BTreeSet<String>>,
) -> anyhow::Result<BTreeSet<String>> {
    let mut in_every: Option<BTreeSet<String>> = None;
    for start in starts {
        let since = changed_since(start)?;
        in_every = Some(match in_every {
            Some(changed) => changed.intersection(&since).cloned().collect(),
            None => since,
        });
    }
    Ok(in_every.unwrap_or_default())
}

fn is_work_tree(tree: &Path) -> bool {
    let (Ok(top), Ok(tree)) = (
        git(tree, &["rev-parse", "--show-toplevel"]),
        tree.canonicalize(),
    ) else {
        return false;
    };
    Path::new(top.trim_end())
        .canonicalize()
        .is_ok_and(|top| top == tree)
}

fn commit_at(dir: &Path, name: &str) -> anyhow::Result<Option<String>> {
    let commit = format!("{name}^{{commit}}");
    let ran = ran(dir, &["rev-parse", "--verify", "--quiet", &commit])?;
    Ok(ran
        .status
        .success()
        .then(|| String::from_utf8_lossy(&ran.stdout).trim().to_owned()))
}

fn parents_of(dir: &Path, commit: &str) -> anyhow::Result<Vec<String>> {
    Ok(
        git(dir, &["rev-list", "--parents", "--max-count=1", commit])?
            .split_whitespace()
            .skip(1)
            .map(String::from)
            .collect(),
    )
}

fn files(dir: &Path, args: &[&str]) -> anyhow::Result<BTreeSet<String>> {
    Ok(git(dir, args)?
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let ran = ran(dir, args)?;
    if !ran.status.success() {
        bail!(
            "git {} in {} failed: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

fn ran(dir: &Path, args: &[&str]) -> anyhow::Result<Output> {
    Command::new("git")
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .output()
        .with_context(|| format!("cannot run git in {}", dir.display()))
}
