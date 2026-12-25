use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};

use crate::added::{insert_unit, log_added, refuse_unfit};
use crate::branches::NamedBy;
use crate::landings::landed_something;
use crate::{Ensured, Error, NewUnit, Tracker, Unit, UnitId, load};

fn standing_undo(conn: &Connection, undone: UnitId) -> Result<Option<UnitId>, Error> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT unit.id FROM undoes JOIN unit ON unit.id = undoes.unit
                 WHERE undone = ?1 AND state != 'dropped' AND (state != 'done' OR {})
                 ORDER BY unit.id LIMIT 1",
                landed_something("unit.id")
            ),
            params![undone.0],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
}

pub fn newest_undo_of_each(conn: &Connection) -> Result<BTreeMap<UnitId, UnitId>, Error> {
    Ok(conn
        .prepare_cached("SELECT undone, max(unit) FROM undoes GROUP BY undone")?
        .query_map([], |row| Ok((UnitId(row.get(0)?), UnitId(row.get(1)?))))?
        .collect::<Result<_, _>>()?)
}

impl Tracker<'_> {
    pub fn add_undo(
        &mut self,
        undone: UnitId,
        new: &NewUnit<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        refuse_unfit(new, None)?;
        let change = self.begin()?;
        load(change.sql(), undone)?;
        if let Some(first) = standing_undo(change.sql(), undone)? {
            let unit = load(change.sql(), first)?;
            change.commit()?;
            return Ok(Ensured::Exists(Box::new(unit)));
        }
        let id = insert_unit(change.sql(), new, None, NamedBy::Store, now)?;
        change.sql().execute(
            "INSERT INTO undoes (unit, undone) VALUES (?1, ?2)",
            params![id.0, undone.0],
        )?;
        change.commit()?;
        log_added(id, new, None);
        tracing::info!(
            name: "unit.undoes",
            machine = State::NAME,
            id = id.0,
            undone = undone.0,
            "unit.undoes"
        );
        Ok(Ensured::Added(id))
    }

    pub fn undone_by(&self, undone: UnitId) -> Result<Option<Unit>, Error> {
        let conn = self.store.sql()?;
        standing_undo(conn, undone)?
            .map(|id| load(conn, id))
            .transpose()
    }

    pub fn undoes(&self, unit: UnitId) -> Result<Option<Unit>, Error> {
        let conn = self.store.sql()?;
        let undone: Option<i64> = conn
            .query_row(
                "SELECT undone FROM undoes WHERE unit = ?1",
                params![unit.0],
                |row| row.get(0),
            )
            .optional()?;
        undone.map(|id| load(conn, UnitId(id))).transpose()
    }
}
