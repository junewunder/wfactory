use rusqlite::Connection;
use serde_json::json;

use crate::Error;
use crate::scope_seats::SHARED_SCOPE;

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
        .prepare(
            "SELECT DISTINCT candidate.scope FROM unit JOIN candidate ON candidate.id = unit.candidate
             WHERE unit.state IN ('ready_to_land', 'landing', 'recalling')
             ORDER BY candidate.scope",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}
