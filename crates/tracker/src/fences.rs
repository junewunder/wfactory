use jiff::{SignedDuration, Timestamp};
use machines::unit::Event;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Claim, Error, Keeps, Outside, Tracker, UnitId, Wait, apply, fenced};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFence {
    pub repo: String,
    pub issue: u64,
    pub branch: String,
    pub claim: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fence {
    pub unit: UnitId,
    pub repo: String,
    pub issue: u64,
    pub branch: String,
    pub claim: String,
    pub pull_request: Option<FencePullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencePullRequest {
    pub number: u64,
    pub url: String,
}

struct FenceRow {
    repo: String,
    issue: i64,
    branch: String,
    claim: String,
    number: Option<i64>,
    url: Option<String>,
}

pub fn fence_of(conn: &Connection, unit: UnitId) -> Result<Option<Fence>, Error> {
    let row = conn
        .query_row(
            "SELECT repo, issue, branch, claim, pull_request, url FROM fence WHERE unit = ?1",
            [unit.0],
            |row| {
                Ok(FenceRow {
                    repo: row.get(0)?,
                    issue: row.get(1)?,
                    branch: row.get(2)?,
                    claim: row.get(3)?,
                    number: row.get(4)?,
                    url: row.get(5)?,
                })
            },
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let count = |column: &'static str, value: i64| {
        u64::try_from(value).map_err(|_| Error::Corrupt {
            id: unit,
            column,
            value: value.to_string(),
        })
    };
    let pull_request = match (row.number, row.url) {
        (Some(number), Some(url)) => Some(FencePullRequest {
            number: count("fence.pull_request", number)?,
            url,
        }),
        _ => None,
    };
    Ok(Some(Fence {
        unit,
        repo: row.repo,
        issue: count("fence.issue", row.issue)?,
        branch: row.branch,
        claim: row.claim,
        pull_request,
    }))
}

pub(crate) fn record_fence(
    conn: &Connection,
    unit: UnitId,
    fence: &NewFence,
    now: Timestamp,
) -> Result<(), Error> {
    let issue = i64::try_from(fence.issue).map_err(|_| Error::Corrupt {
        id: unit,
        column: "fence.issue",
        value: fence.issue.to_string(),
    })?;
    conn.execute(
        "INSERT INTO fence (unit, repo, issue, branch, claim, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (unit) DO NOTHING",
        params![
            unit.0,
            fence.repo,
            issue,
            fence.branch,
            fence.claim,
            now.as_millisecond()
        ],
    )?;
    Ok(())
}

pub(crate) fn forget_fence_pull_request(conn: &Connection, unit: UnitId) -> Result<(), Error> {
    conn.execute(
        "UPDATE fence SET pull_request = NULL, url = NULL WHERE unit = ?1",
        [unit.0],
    )?;
    Ok(())
}

impl Tracker<'_> {
    pub fn claim_outside_fenced(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
        candidate: &Outside,
        fence: &NewFence,
    ) -> Result<Result<Claim, Wait>, Error> {
        self.claim_outside_with(
            holder,
            ttl,
            now,
            std::slice::from_ref(candidate),
            Some(fence),
        )
    }

    pub fn fence_opened(
        &mut self,
        id: UnitId,
        attempt: u32,
        pull_request: &FencePullRequest,
    ) -> Result<(), Error> {
        let number = i64::try_from(pull_request.number).map_err(|_| Error::Corrupt {
            id,
            column: "fence.pull_request",
            value: pull_request.number.to_string(),
        })?;
        let change = self.begin()?;
        fenced(change.sql(), id, attempt)?;
        let changed = change.sql().execute(
            "UPDATE fence SET pull_request = ?1, url = ?2 WHERE unit = ?3",
            params![number, pull_request.url, id.0],
        )?;
        if changed == 0 {
            return Err(Error::NoFence { id });
        }
        change.commit()?;
        tracing::info!(
            name: "fence.opened",
            unit = id.0,
            attempt,
            pull_request = pull_request.number,
            url = pull_request.url,
            "fence.opened"
        );
        Ok(())
    }

    pub fn lose(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<crate::Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        apply(
            &mut change,
            unit.id,
            Event::Release,
            &holder,
            note,
            now,
            Keeps::Nothing,
        )?;
        let unit = apply(
            &mut change,
            unit.id,
            Event::Drop,
            &holder,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(unit)
    }
}
