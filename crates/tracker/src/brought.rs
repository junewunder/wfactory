use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Tracker, UnitId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brought {
    pub head: String,
    pub base: String,
}

impl Tracker<'_> {
    pub fn bringing(mut self, brought: Option<Brought>) -> Self {
        self.brings = brought;
        self
    }

    pub fn forget_brought(&mut self, unit: UnitId, attempt: u32) -> Result<(), Error> {
        let change = self.begin()?;
        change.sql().execute(
            "DELETE FROM brought WHERE unit = ?1 AND attempt = ?2",
            params![unit.0, attempt],
        )?;
        change.commit()?;
        Ok(())
    }
}

pub(crate) fn record_brought(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
    brought: &Brought,
    now: Timestamp,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO brought (unit, attempt, head, base, at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            unit.0,
            attempt,
            brought.head,
            brought.base,
            now.as_millisecond()
        ],
    )?;
    Ok(())
}

pub(crate) fn log_brought(unit: UnitId, attempt: u32, brought: Option<&Brought>) {
    if let Some(brought) = brought {
        tracing::info!(
            name: "unit.commits_brought",
            unit = unit.0,
            attempt,
            head = brought.head,
            base = brought.base,
            "unit.commits_brought"
        );
    }
}

pub fn brought_at(conn: &Connection, unit: UnitId, attempt: u32) -> Result<Option<Brought>, Error> {
    Ok(conn
        .query_row(
            "SELECT head, base FROM brought WHERE unit = ?1 AND attempt = ?2",
            params![unit.0, attempt],
            |row| {
                Ok(Brought {
                    head: row.get(0)?,
                    base: row.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn unit_of_each_brought_head(conn: &Connection) -> Result<BTreeMap<String, UnitId>, Error> {
    Ok(conn
        .prepare(
            "SELECT brought.head, unit.id FROM brought JOIN unit ON unit.id = brought.unit
             ORDER BY unit.state IN ('done', 'dropped') DESC, unit.id",
        )?
        .query_map([], |row| Ok((row.get(0)?, UnitId(row.get(1)?))))?
        .collect::<Result<_, _>>()?)
}
