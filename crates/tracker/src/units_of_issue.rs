use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, named_params};
use serde::{Deserialize, Serialize};

use crate::{Error, Transition, Unit, UnitId, load, transitions_of};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuePeople {
    pub asked_by: String,
    pub approved_by: String,
}

pub fn has_issue_claim(conn: &Connection, id: UnitId) -> Result<bool, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM fence WHERE unit = ?2)
                 OR EXISTS (SELECT 1 FROM transition
                            WHERE machine = ?1 AND subject = ?2 AND event = 'claim'
                              AND json_extract(detail, '$.issue_people') IS NOT NULL)",
        )?
        .query_row((State::NAME, id.0), |row| row.get(0))?)
}

pub fn issue_people_at(
    conn: &Connection,
    id: UnitId,
    attempt: Option<u32>,
) -> Result<Option<IssuePeople>, Error> {
    let mut query = conn.prepare_cached(
        "SELECT json_extract(detail, '$.issue_people') FROM transition
         WHERE machine = ?1 AND subject = ?2 AND event = 'claim'
           AND json_extract(detail, '$.attempt') = coalesce(?3, (SELECT attempt FROM unit WHERE id = ?2))"
    )?;
    let people: Option<String> = query
        .query_row(rusqlite::params![State::NAME, id.0, attempt], |row| {
            row.get(0)
        })
        .optional()?
        .flatten();
    Ok(people.map(|text| serde_json::from_str(&text)).transpose()?)
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnitOfIssue {
    pub unit: Unit,
    pub branch: Option<String>,
    pub transitions: Vec<Transition>,
}

pub fn units_of_issue(
    conn: &Connection,
    key: &str,
    repo: &str,
    issue: u64,
) -> Result<Vec<UnitOfIssue>, Error> {
    let ids: Vec<i64> = conn
        .prepare_cached(
            "SELECT id FROM unit WHERE key = :key COLLATE NOCASE
             UNION
             SELECT unit FROM fence WHERE repo = :repo COLLATE NOCASE AND issue = :issue
             ORDER BY 1 DESC",
        )?
        .query_map(
            named_params! {":key": key, ":repo": repo, ":issue": i64::try_from(issue).unwrap_or(i64::MAX)},
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    ids.into_iter()
        .map(|id| {
            let branch = conn
                .query_row("SELECT name FROM branch WHERE unit = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()?;
            Ok(UnitOfIssue {
                unit: load(conn, UnitId(id))?,
                branch,
                transitions: transitions_of(conn, UnitId(id))?,
            })
        })
        .collect()
}
