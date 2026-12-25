use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Tracker, Unit, UnitId, load};

pub(crate) fn record_made_like(
    conn: &Connection,
    unit: UnitId,
    earlier: UnitId,
) -> Result<(), Error> {
    load(conn, earlier)?;
    conn.execute(
        "INSERT INTO made_like (unit, earlier) VALUES (?1, ?2)",
        params![unit.0, earlier.0],
    )?;
    Ok(())
}

pub(crate) fn log_made_like(unit: UnitId, earlier: UnitId) {
    tracing::info!(
        name: "unit.made_like",
        machine = State::NAME,
        id = unit.0,
        earlier = earlier.0,
        "unit.made_like"
    );
}

impl Tracker<'_> {
    pub fn made_like(&self, unit: UnitId) -> Result<Option<Unit>, Error> {
        let conn = self.store.sql()?;
        let earlier: Option<i64> = conn
            .query_row(
                "SELECT earlier FROM made_like WHERE unit = ?1",
                params![unit.0],
                |row| row.get(0),
            )
            .optional()?;
        earlier.map(|id| load(conn, UnitId(id))).transpose()
    }

    pub fn made_from(&self, earlier: UnitId) -> Result<Vec<Unit>, Error> {
        let conn = self.store.sql()?;
        let made: Vec<i64> = conn
            .prepare_cached("SELECT unit FROM made_like WHERE earlier = ?1 ORDER BY unit")?
            .query_map(params![earlier.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        made.into_iter().map(|id| load(conn, UnitId(id))).collect()
    }
}
