use rusqlite::{Connection, params};
use tracker::UnitId;

use crate::Error;
use crate::land::stack::{STACK_PUSH_STEP, STACK_REBASE_STEP};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandedUnchecked {
    pub commit: String,
    pub unit: UnitId,
    pub checked_at: String,
}

pub fn landed_unchecked(conn: &Connection) -> Result<Vec<LandedUnchecked>, Error> {
    Ok(conn
        .prepare(
            "SELECT json_extract(placed.value, '$.head') AS head, candidate.unit,
                    json_extract(pushed.input, '$.commit') AS top
             FROM effect AS pushed
             JOIN effect AS rebased ON rebased.id = (
               SELECT max(before.id) FROM effect AS before
               WHERE before.unit = pushed.unit AND before.attempt = pushed.attempt
                 AND before.kind = ?2 AND before.seq < pushed.seq)
             JOIN json_each(rebased.result, '$.placed') AS placed
             JOIN candidate ON candidate.id = json_extract(placed.value, '$.candidate')
             WHERE pushed.kind = ?1 AND json_extract(pushed.result, '$.push') = 'landed'
               AND head != top
             ORDER BY pushed.id, placed.key",
        )?
        .query_map(params![STACK_PUSH_STEP, STACK_REBASE_STEP], |row| {
            Ok(LandedUnchecked {
                commit: row.get(0)?,
                unit: UnitId(row.get(1)?),
                checked_at: row.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}
