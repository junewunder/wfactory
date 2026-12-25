use rusqlite::{Connection, params};

use crate::{Error, UnitId, WAIT_STEP, WaitInput};

pub(crate) struct WaitRow {
    pub(crate) unit: UnitId,
    pub(crate) input: WaitInput,
}

pub(crate) fn read_wait_input(
    conn: &Connection,
    unit: UnitId,
    effect: i64,
    input: &str,
    began_by: Option<&str>,
) -> Result<Option<WaitInput>, Error> {
    let error = match serde_json::from_str(input) {
        Ok(read) => return Ok(Some(read)),
        Err(error) => error,
    };
    let running = store::told_build(conn)?;
    if running.is_none() || began_by == running.as_deref() {
        return Err(Error::Corrupt {
            id: unit,
            column: "effect.input",
            value: input.to_owned(),
        });
    }
    tracing::warn!(
        name: "wait.unread_from_another_build",
        unit = unit.0,
        effect,
        began_by,
        why = %error,
        "wait.unread_from_another_build"
    );
    Ok(None)
}

pub(crate) fn open_waits(conn: &Connection, states: &str) -> Result<Vec<WaitRow>, Error> {
    let rows: Vec<(i64, i64, String, Option<String>)> = conn
        .prepare_cached(&format!(
            "SELECT effect.unit, effect.id, effect.input, effect.build FROM effect JOIN unit ON unit.id = effect.unit
             WHERE effect.kind = ?1 AND effect.result IS NULL AND effect.attempt = unit.attempt
               AND unit.state IN ({states})"
        ))?
        .query_map(params![WAIT_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut read = Vec::new();
    for (unit, effect, input, began_by) in rows {
        let unit = UnitId(unit);
        if let Some(input) = read_wait_input(conn, unit, effect, &input, began_by.as_deref())? {
            read.push(WaitRow { unit, input });
        }
    }
    Ok(read)
}
