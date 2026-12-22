use std::collections::BTreeMap;
use std::path::Path;

use lane::issue_of_key;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::{PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP};
use wf::{IssueRef, Merges, Tracker, UnitId, anyhow, issue_key};

use crate::owner_view::OwnerViews;

const DATABASE_FILE: &str = "state.db";

#[derive(Debug, Default)]
pub struct Work {
    by_key: BTreeMap<String, Vec<UnitWork>>,
    pub(crate) owner_views: OwnerViews,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitWork {
    pub unit: UnitId,
    pub state: String,
    pub attempts: u32,
    pub pull_request: Option<PullRequest>,
    pub landed_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
}

pub(crate) fn opened(state_dir: &Path) -> Result<Store, store::Error> {
    Store::open(&state_dir.join(DATABASE_FILE), uuid::Uuid::nil())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergedBy {
    NoPullRequest,
    NotRecorded,
    Recorded(Merges),
}

pub(crate) fn merged_by(conn: &Connection, unit: UnitId) -> Result<MergedBy, store::Error> {
    let landed: Option<Option<String>> = conn
        .query_row(
            "SELECT (SELECT json_extract(opened.input, '$.merges') FROM effect AS opened
                     WHERE opened.unit = landed.unit AND opened.attempt = landed.attempt AND opened.kind = ?2
                     ORDER BY opened.id DESC LIMIT 1)
             FROM effect AS landed
             WHERE landed.unit = ?1 AND landed.kind = ?3 AND landed.result IS NOT NULL
             ORDER BY landed.id DESC LIMIT 1",
            params![unit.0, PULL_REQUEST_STEP, PULL_REQUEST_LANDED_STEP],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match landed {
        None => MergedBy::NoPullRequest,
        Some(merges) => merges
            .and_then(|merges| serde_json::from_value(merges.into()).ok())
            .map_or(MergedBy::NotRecorded, MergedBy::Recorded),
    })
}

impl Work {
    pub fn read(state_dir: &Path) -> anyhow::Result<Work> {
        Work::of(&mut opened(state_dir)?)
    }

    pub(crate) fn of(store: &mut Store) -> anyhow::Result<Work> {
        let mut units = Tracker::new(store).list(None)?;
        units.sort_by_key(|unit| unit.id);
        let mut work = Work {
            by_key: BTreeMap::new(),
            owner_views: OwnerViews::read(store.sql()?)?,
        };
        for unit in units {
            let Some(key) = unit.key else {
                continue;
            };
            let sql = store.sql()?;
            work.by_key.entry(key).or_default().push(UnitWork {
                unit: unit.id,
                state: unit.state.to_string(),
                attempts: unit.attempt,
                pull_request: tracker::fence_of(sql, unit.id)?
                    .and_then(|fence| fence.pull_request)
                    .map(|opened| PullRequest {
                        number: opened.number,
                        url: opened.url,
                    }),
                landed_commit: tracker::landed_commit(sql, unit.id)?,
            });
        }
        Ok(work)
    }

    pub(crate) fn by_issue(&self) -> impl Iterator<Item = (IssueRef, &[UnitWork])> {
        self.by_key
            .iter()
            .filter_map(|(key, units)| Some((issue_of_key(key)?, units.as_slice())))
    }

    pub fn on(&self, repo: &str, issue: u64) -> &[UnitWork] {
        self.by_key
            .get(&issue_key(repo, issue))
            .map_or(&[], Vec::as_slice)
    }
}

impl UnitWork {
    pub(crate) fn words(&self) -> String {
        let attempts = match self.attempts {
            1 => String::from("1 attempt"),
            more => format!("{more} attempts"),
        };
        let pull_request = match &self.pull_request {
            Some(opened) => format!("pull request #{}", opened.number),
            None => String::from("no pull request"),
        };
        let landed = match &self.landed_commit {
            Some(commit) => format!("landed as {commit}"),
            None => String::from("nothing landed"),
        };
        format!(
            "unit {} ({}), {attempts}, {pull_request}, {landed}",
            self.unit, self.state
        )
    }
}
