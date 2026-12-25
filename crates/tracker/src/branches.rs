use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use store::BRANCH_TAG_KEY;

use crate::{Error, UnitId};

pub const BRANCH_PREFIX: &str = "wf/";
pub const STORE_UNIT_WORD: &str = "unit-";
pub const KEY_CLASHING_WITH_STORE_UNITS: &str = "key-";

const SAFE_PUNCTUATION: &str = "._-";
const REF_LOCK_SUFFIX: &str = ".lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamedBy<'a> {
    Store,
    OutsideKey(&'a str),
}

pub fn branch_from_key(key: &str) -> String {
    let mut name = String::new();
    let mut in_a_run = false;
    for c in key.chars() {
        if c.is_ascii_alphanumeric() || SAFE_PUNCTUATION.contains(c) {
            name.push(c.to_ascii_lowercase());
            in_a_run = false;
        } else if !in_a_run {
            name.push('-');
            in_a_run = true;
        }
    }
    loop {
        let before = name.clone();
        while name.contains("..") {
            name = name.replace("..", ".");
        }
        name = name.trim_matches(['-', '.']).to_owned();
        if let Some(stripped) = name.strip_suffix(REF_LOCK_SUFFIX) {
            name = stripped.to_owned();
        }
        if name == before {
            break;
        }
    }
    if name.is_empty() {
        name = key.bytes().map(|byte| format!("{byte:02x}")).collect();
    }
    if name.starts_with(STORE_UNIT_WORD) {
        name = format!("{KEY_CLASHING_WITH_STORE_UNITS}{name}");
    }
    format!("{BRANCH_PREFIX}{name}")
}

pub fn branch_in_store(tag: &str, unit: UnitId) -> String {
    format!("{BRANCH_PREFIX}{STORE_UNIT_WORD}{tag}-{unit}")
}

pub fn branch_tag(conn: &Connection) -> Result<String, Error> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        params![BRANCH_TAG_KEY],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(Error::NoBranchTag)
}

pub(crate) fn record_branch(
    conn: &Connection,
    unit: UnitId,
    named_by: NamedBy<'_>,
) -> Result<(), Error> {
    let name = match named_by {
        NamedBy::Store => branch_in_store(&branch_tag(conn)?, unit),
        NamedBy::OutsideKey(key) => branch_from_key(key),
    };
    conn.execute(
        "INSERT INTO branch (unit, name) VALUES (?1, ?2)",
        params![unit.0, name],
    )?;
    Ok(())
}

pub(crate) fn name_by_key(conn: &Connection, unit: UnitId) -> Result<bool, Error> {
    let found: Option<(String, Option<String>, bool)> = conn
        .query_row(
            "SELECT branch.name, unit.key,
                    unit.state = 'queued' AND unit.attempt = 0
                    AND NOT EXISTS (SELECT 1 FROM fence WHERE fence.unit = unit.id)
             FROM branch JOIN unit ON unit.id = branch.unit WHERE branch.unit = ?1",
            [unit.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((was, Some(key), never_claimed)) = found else {
        return Ok(false);
    };
    let named = branch_from_key(&key);
    let in_store = format!("{BRANCH_PREFIX}{STORE_UNIT_WORD}");
    if !never_claimed || was == named || !was.starts_with(&in_store) {
        return Ok(false);
    }
    conn.execute(
        "UPDATE branch SET name = ?1 WHERE unit = ?2",
        params![named, unit.0],
    )?;
    tracing::info!(
        name: "unit.branch_named_by_key",
        id = unit.0,
        key,
        was,
        named,
        "unit.branch_named_by_key"
    );
    Ok(true)
}

pub fn branch_of(conn: &Connection, unit: UnitId) -> Result<String, Error> {
    conn.query_row("SELECT name FROM branch WHERE unit = ?1", [unit.0], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or(Error::NoSuchUnit(unit))
}

pub fn branch_owners(conn: &Connection) -> Result<BTreeMap<String, UnitId>, Error> {
    let mut owners = BTreeMap::new();
    let mut statement = conn.prepare_cached("SELECT name, unit FROM branch ORDER BY unit")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, UnitId(row.get(1)?)))
    })?;
    for row in rows {
        let (name, unit) = row?;
        owners.insert(name, unit);
    }
    Ok(owners)
}

#[cfg(test)]
mod tests {
    use super::branch_from_key;

    #[test]
    fn a_key_names_a_branch_git_accepts() {
        assert_eq!(
            branch_from_key("github:OWNER/REPO#12"),
            "wf/github-owner-repo-12"
        );
        assert_eq!(branch_from_key("a  b//c"), "wf/a-b-c");
        assert_eq!(branch_from_key("-.x..y.lock."), "wf/x.y");
        assert_eq!(branch_from_key("x.lock.lock"), "wf/x");
        assert_eq!(branch_from_key("@{x}"), "wf/x");
        assert_eq!(branch_from_key("###"), "wf/232323");
        assert_eq!(branch_from_key("unit-1"), "wf/key-unit-1");
        assert_eq!(branch_from_key("ünïcode"), "wf/n-code");
    }
}
