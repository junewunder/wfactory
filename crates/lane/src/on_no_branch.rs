use std::path::Path;

use rusqlite::params;
use serde_json::Value;
use store::Store;
use tracker::UnitId;

use crate::git::Git;
use crate::land::LANDING_REBASE_STEP;
use crate::pull_request::is_ancestor;
use crate::session::{SESSION_STEP, SessionRecord};
use crate::workspace::REBASE_STEP;
use crate::{DEFAULT_GIT_LIMIT, Error};

struct Work {
    commit: String,
    rebased_as: Vec<String>,
}

pub fn sessions_work_on_no_branch(
    store: &Store,
    root: &Path,
    unit: UnitId,
) -> Result<Vec<String>, Error> {
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let steps: Vec<(String, String, String)> = store
        .sql()?
        .prepare(
            "SELECT kind, input, result FROM effect
             WHERE unit = ?1 AND kind IN (?2, ?3, ?4) AND result IS NOT NULL ORDER BY id",
        )?
        .query_map(
            params![unit.0, SESSION_STEP, REBASE_STEP, LANDING_REBASE_STEP],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut works: Vec<Work> = Vec::new();
    for (kind, input, result) in steps {
        if kind == SESSION_STEP {
            let record: SessionRecord = serde_json::from_str(&result)?;
            if let Some(commit) = record.work() {
                works.push(Work {
                    commit: commit.to_owned(),
                    rebased_as: Vec::new(),
                });
            }
            continue;
        }
        let (input, result): (Value, Value) = (
            serde_json::from_str(&input)?,
            serde_json::from_str(&result)?,
        );
        let checked_last = || works.last()?.names().last().cloned();
        let from = match kind.as_str() {
            REBASE_STEP => input.get("from").and_then(Value::as_str).map(String::from),
            _ => checked_last(),
        };
        let (Some(from), Some(head)) = (from, result.get("head").and_then(Value::as_str)) else {
            continue;
        };
        for work in &mut works {
            if holds_any(&git, root, &from, work)? {
                work.rebased_as.push(head.to_owned());
            }
        }
    }
    let mut lost = Vec::new();
    for work in works {
        let mut kept = false;
        for commit in work.names() {
            kept = kept || on_a_branch(&git, root, commit)?;
        }
        if !kept && !lost.contains(&work.commit) {
            lost.push(work.commit);
        }
    }
    Ok(lost)
}

impl Work {
    fn names(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.commit).chain(&self.rebased_as)
    }
}

fn holds_any(git: &Git<'_>, root: &Path, from: &str, work: &Work) -> Result<bool, Error> {
    if !exists(git, root, from)? {
        return Ok(work.names().any(|commit| commit == from));
    }
    for commit in work.names() {
        if exists(git, root, commit)? && is_ancestor(git, root, commit, from)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn exists(git: &Git<'_>, root: &Path, commit: &str) -> Result<bool, Error> {
    let object = format!("{commit}^{{commit}}");
    Ok(git.ran(root, &["cat-file", "-e", &object])?.code == Some(0))
}

fn on_a_branch(git: &Git<'_>, root: &Path, commit: &str) -> Result<bool, Error> {
    if !exists(git, root, commit)? {
        return Ok(false);
    }
    let contains = format!("--contains={commit}");
    let found = git.run(
        root,
        &[
            "for-each-ref",
            "--count=1",
            &contains,
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    Ok(!found.is_empty())
}
