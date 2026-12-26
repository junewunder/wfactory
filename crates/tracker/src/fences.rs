use jiff::{SignedDuration, Timestamp};
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{Claim, Error, Keeps, Outside, Tracker, UnitId, Wait, apply, fenced};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFence {
    pub repo: String,
    pub issue: u64,
    pub claim: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fence {
    pub unit: UnitId,
    pub key: Option<String>,
    pub repo: String,
    pub issue: u64,
    pub branch: String,
    pub claim: String,
    pub pull_request: Option<FencePullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FencePullRequest {
    pub number: u64,
    pub url: String,
}

fn beside_key(unit: UnitId) -> String {
    format!("pull_requests_beside_claim/{unit}")
}

pub fn pull_requests_beside_claim(
    conn: &Connection,
    unit: UnitId,
) -> Result<Vec<FencePullRequest>, Error> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [beside_key(unit)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(saved
        .map(|json| serde_json::from_str(&json))
        .transpose()?
        .unwrap_or_default())
}

fn keep_beside_claim(
    conn: &Connection,
    unit: UnitId,
    beside: &[FencePullRequest],
) -> Result<(), Error> {
    if beside.is_empty() {
        conn.execute("DELETE FROM meta WHERE key = ?1", [beside_key(unit)])?;
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![beside_key(unit), serde_json::to_string(beside)?],
        )?;
    }
    Ok(())
}

struct FenceRow {
    repo: String,
    key: Option<String>,
    issue: i64,
    claim: String,
    number: Option<i64>,
    url: Option<String>,
}

pub fn fence_of(conn: &Connection, unit: UnitId) -> Result<Option<Fence>, Error> {
    let row = conn
        .query_row(
            "SELECT fence.repo, fence.issue, fence.claim, fence.pull_request, fence.url, unit.key FROM fence JOIN unit ON unit.id = fence.unit WHERE fence.unit = ?1",
            [unit.0],
            |row| {
                Ok(FenceRow {
                    repo: row.get(0)?,
                    issue: row.get(1)?,
                    claim: row.get(2)?,
                    number: row.get(3)?,
                    url: row.get(4)?,
                    key: row.get(5)?,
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
        key: row.key,
        repo: row.repo,
        issue: count("fence.issue", row.issue)?,
        branch: crate::branch_of(conn, unit)?,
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
        "INSERT INTO fence (unit, repo, issue, claim, at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (unit) DO NOTHING",
        params![unit.0, fence.repo, issue, fence.claim, now.as_millisecond()],
    )?;
    Ok(())
}

pub(crate) fn forget_fence_pull_request(
    conn: &Connection,
    unit: UnitId,
) -> Result<Option<FencePullRequest>, Error> {
    let forgotten = fence_of(conn, unit)?.and_then(|fence| fence.pull_request);
    if forgotten.is_some() {
        conn.execute(
            "UPDATE fence SET pull_request = NULL, url = NULL WHERE unit = ?1",
            [unit.0],
        )?;
        keep_beside_claim(conn, unit, &[])?;
    }
    Ok(forgotten)
}

pub(crate) fn log_forgotten(unit: UnitId, attempt: u32, forgotten: Option<&FencePullRequest>) {
    if let Some(forgotten) = forgotten {
        tracing::info!(
            name: "fence.pull_request_forgotten",
            unit = unit.0,
            attempt,
            number = forgotten.number,
            url = forgotten.url,
            "fence.pull_request_forgotten"
        );
    }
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
        self.fence_opened_beside(id, attempt, pull_request, &[])
    }

    pub fn fence_opened_beside(
        &mut self,
        id: UnitId,
        attempt: u32,
        pull_request: &FencePullRequest,
        beside: &[FencePullRequest],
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
        keep_beside_claim(change.sql(), id, beside)?;
        change.commit()?;
        tracing::info!(
            name: "fence.opened",
            beside = ?beside,
            unit = id.0,
            attempt,
            pull_request = pull_request.number,
            url = pull_request.url,
            "fence.opened"
        );
        Ok(())
    }

    pub fn fence_reclaimed(&mut self, id: UnitId, attempt: u32, claim: &str) -> Result<(), Error> {
        let change = self.begin()?;
        fenced(change.sql(), id, attempt)?;
        let changed = change.sql().execute(
            "UPDATE fence SET claim = ?1 WHERE unit = ?2",
            params![claim, id.0],
        )?;
        if changed == 0 {
            return Err(Error::NoFence { id });
        }
        change.commit()?;
        Ok(())
    }

    pub fn lose_at_rest(
        &mut self,
        lost: &Fence,
        note: &str,
        now: Timestamp,
    ) -> Result<Option<crate::Unit>, Error> {
        let mut change = self.begin()?;
        let state = crate::load(change.sql(), lost.unit)?.state;
        let at_rest = matches!(state, State::Queued | State::Waiting | State::Stuck);
        if !at_rest || fence_of(change.sql(), lost.unit)?.as_ref() != Some(lost) {
            return Ok(None);
        }
        let unit = apply(
            &mut change,
            lost.unit,
            Event::Drop,
            crate::FACTORY_ACTOR,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(Some(unit))
    }

    pub fn lose(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<crate::Unit, Error> {
        self.lose_with_cause(id, attempt, note, crate::Cause::Unclassified, now)
    }

    pub fn lose_with_cause(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        cause: crate::Cause,
        now: Timestamp,
    ) -> Result<crate::Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        if matches!(unit.state, State::Parking | State::Requeueing)
            && !crate::landed_in(change.sql(), unit.id, attempt)?
        {
            apply(
                &mut change,
                unit.id,
                Event::Drop,
                &holder,
                note,
                now,
                Keeps::Nothing,
            )?;
        }
        let asked = crate::load(change.sql(), unit.id)?;
        if let Some(ended) = crate::settle_called_off(&mut change, &asked, &holder, note, now)? {
            change.commit()?;
            return Ok(ended);
        }
        apply(
            &mut change,
            unit.id,
            Event::Release,
            &holder,
            note,
            now,
            Keeps::Cause(cause),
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
