use std::fmt::Display;

use jobs::JobId;
use rusqlite::{Connection, named_params};
use serde::Serialize;

use crate::needs::{LEFT_RUNNING, NEEDS_MET};
use crate::{Error, TAKEN, Tracker, UnitId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftRunning {
    pub unit: UnitId,
    pub title: String,
    pub attempt: u32,
    pub job: JobId,
}

impl Display for LeftRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unit {} {:?} waits for job {}, which its attempt {} left running",
            self.unit, self.title, self.job, self.attempt
        )
    }
}

impl LeftRunning {
    pub fn line(&self) -> String {
        format!(
            "    waits for job {}, which attempt {} left running: it is claimed once that job ends, at its limit at the latest",
            self.job, self.attempt
        )
    }
}

impl Tracker<'_> {
    pub fn left_running(&self) -> Result<Vec<LeftRunning>, Error> {
        left_running(self.store.sql()?, "[]", "[]", "state = 'queued'", None)
    }
}

pub(crate) fn left_running_taken(
    conn: &Connection,
    only: &str,
    not: &str,
    now: jiff::Timestamp,
) -> Result<Vec<LeftRunning>, Error> {
    left_running(conn, only, not, NEEDS_MET, Some(now))
}

pub(crate) fn left_running_of(conn: &Connection, id: UnitId) -> Result<Option<LeftRunning>, Error> {
    Ok(left_running(conn, "[]", "[]", "state = 'queued'", None)?
        .into_iter()
        .find(|left| left.unit == id))
}

fn left_running(
    conn: &Connection,
    only: &str,
    not: &str,
    held: &str,
    now: Option<jiff::Timestamp>,
) -> Result<Vec<LeftRunning>, Error> {
    let sql = format!(
        "SELECT unit.id, unit.title, unit.attempt,
                (SELECT job.id FROM job WHERE job.state IN ('launching', 'running', 'stopping')
                   AND job.tag LIKE 't' || unit.id || '.a' || unit.attempt || '.%' ORDER BY job.id LIMIT 1)
         FROM unit WHERE {held} AND {TAKEN} AND {LEFT_RUNNING} ORDER BY unit.id"
    );
    let read = |row: &rusqlite::Row<'_>| {
        Ok(LeftRunning {
            unit: UnitId(row.get(0)?),
            title: row.get(1)?,
            attempt: row.get(2)?,
            job: JobId(row.get(3)?),
        })
    };
    let mut statement = conn.prepare_cached(&sql)?;
    let found = match now {
        Some(now) => statement
            .query_map(
                named_params! {":only": only, ":not": not, ":now": now.as_millisecond()},
                read,
            )?
            .collect::<Result<_, _>>()?,
        None => statement
            .query_map(named_params! {":only": only, ":not": not}, read)?
            .collect::<Result<_, _>>()?,
    };
    Ok(found)
}
