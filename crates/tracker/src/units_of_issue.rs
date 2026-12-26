use rusqlite::{Connection, OptionalExtension, named_params};

use crate::{Error, Transition, Unit, UnitId, load, transitions_of};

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
