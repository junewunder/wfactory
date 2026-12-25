use jiff::Timestamp;
use rusqlite::Connection;
use serde_json::json;

use crate::scope_seats::SHARED_SCOPE;
use crate::{Error, UnitId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanderTakes {
    Every,
    Scope(String),
    Shared { named: Vec<String> },
}

pub(crate) const TAKES: &str = "(:takes = 'every'
   OR (:takes = 'scope' AND candidate.scope = :scope)
   OR (:takes = 'shared' AND (candidate.scope IS NULL OR candidate.scope = :shared
       OR candidate.scope NOT IN (SELECT value FROM json_each(:named)))))";

pub(crate) const NOT_ON_A_BROKEN_BASE: &str = "(candidate.broken_base IS NULL
   OR (:tip IS NOT NULL AND candidate.broken_base != :tip))";

pub(crate) struct TakesParams {
    takes: &'static str,
    scope: Option<String>,
    named: String,
}

impl LanderTakes {
    pub(crate) fn params(&self) -> TakesParams {
        match self {
            LanderTakes::Every => TakesParams {
                takes: "every",
                scope: None,
                named: String::from("[]"),
            },
            LanderTakes::Scope(scope) => TakesParams {
                takes: "scope",
                scope: Some(scope.clone()),
                named: String::from("[]"),
            },
            LanderTakes::Shared { named } => TakesParams {
                takes: "shared",
                scope: None,
                named: json!(named).to_string(),
            },
        }
    }
}

impl TakesParams {
    pub(crate) fn named(&self) -> [(&str, &dyn rusqlite::ToSql); 4] {
        [
            (":takes", &self.takes),
            (":scope", &self.scope),
            (":shared", &SHARED_SCOPE),
            (":named", &self.named),
        ]
    }
}

pub fn scopes_to_land(conn: &Connection) -> Result<Vec<Option<String>>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT DISTINCT candidate.scope FROM unit JOIN candidate ON candidate.id = unit.candidate
             WHERE unit.state IN ('ready_to_land', 'landing', 'recalling')
             ORDER BY candidate.scope",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedToALander {
    pub unit: UnitId,
    pub scope: Option<String>,
    pub handed_at: Timestamp,
}

pub fn handed_to_a_lander(conn: &Connection) -> Result<Vec<HandedToALander>, Error> {
    let rows: Vec<(i64, Option<String>, i64)> = conn
        .prepare_cached(
            "SELECT unit.id, candidate.scope, candidate.handed_at
             FROM unit JOIN candidate ON candidate.id = unit.candidate
             WHERE unit.state IN ('ready_to_land', 'landing', 'recalling')
             ORDER BY candidate.handed_at, unit.id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(unit, scope, at)| {
            Ok(HandedToALander {
                unit: UnitId(unit),
                scope,
                handed_at: Timestamp::from_millisecond(at).map_err(|_| Error::CorruptTime {
                    table: "candidate",
                    column: "handed_at",
                    value: at,
                })?,
            })
        })
        .collect()
}
