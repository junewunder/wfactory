use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, Transaction, TransactionBehavior, params, params_from_iter};
use uuid::Uuid;

use crate::schema::{
    self, BRANCH_TAG_BYTES, BRANCH_TAG_KEY, OpenRun, SESSIONS_FROM_KEY, STORE_ID_KEY,
};
use crate::{Error, texts, without_triggers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedFolder {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewIds {
    pub store: Option<Uuid>,
    pub sessions_from: Uuid,
}

pub fn restore_copy(
    backup: &Path,
    copy: &Path,
    moved: &[MovedFolder],
    ids: NewIds,
) -> Result<(), Error> {
    crate::copy_to(backup, copy)?;
    let (mut conn, ..) = schema::open(copy, Uuid::nil(), OpenRun::IsMoved)?;
    conn.pragma_update(None, "foreign_keys", false)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let written = Written::of(moved);
    let rows = if written.moves_nothing() {
        0
    } else {
        without_triggers(&tx, || rewrite_every_table(&tx, &written))?
    };
    renew_ids(&tx, ids)?;
    tx.commit()?;
    tracing::info!(name: "store.restored", rows_moved = rows, new_id = ids.store.map(|id| id.to_string()), "store.restored");
    Ok(())
}

fn renew_ids(tx: &Transaction<'_>, ids: NewIds) -> Result<(), Error> {
    let mut put = tx.prepare("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")?;
    if let Some(id) = ids.store {
        put.execute(params![STORE_ID_KEY, id.to_string()])?;
    }
    put.execute(params![SESSIONS_FROM_KEY, ids.sessions_from.to_string()])?;
    tx.execute(
        "UPDATE meta SET value = lower(hex(randomblob(?2))) WHERE key = ?1",
        params![BRANCH_TAG_KEY, BRANCH_TAG_BYTES],
    )?;
    Ok(())
}

fn rewrite_every_table(tx: &Transaction<'_>, written: &Written) -> Result<usize, Error> {
    let mut rows = 0;
    for table in texts(
        tx,
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )? {
        rows += rewrite_table(tx, &table, written)?;
    }
    Ok(rows)
}

fn rewrite_table(tx: &Transaction<'_>, table: &str, written: &Written) -> Result<usize, Error> {
    let columns: Vec<(String, i64)> = tx
        .prepare("SELECT name, pk FROM pragma_table_info(?1) ORDER BY cid")?
        .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let listed: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
    let mut keys: Vec<(i64, usize)> = columns
        .iter()
        .enumerate()
        .filter(|(_, (_, pk))| *pk > 0)
        .map(|(at, (_, pk))| (*pk, at))
        .collect();
    keys.sort_unstable();
    let rows: Vec<Vec<Value>> = tx
        .prepare(&format!("SELECT {} FROM {table}", listed.join(", ")))?
        .query_map([], |row| (0..listed.len()).map(|at| row.get(at)).collect())?
        .collect::<Result<_, _>>()?;
    let mut changed = 0;
    for row in rows {
        let new: Vec<(usize, String)> = row
            .iter()
            .enumerate()
            .filter_map(|(at, value)| match value {
                Value::Text(text) => Some((at, written.moved(text)?)),
                _ => None,
            })
            .collect();
        if new.is_empty() {
            continue;
        }
        let set: Vec<String> = new
            .iter()
            .map(|(at, _)| format!("{} = ?", listed[*at]))
            .collect();
        let of_row: Vec<String> = if keys.is_empty() {
            listed.iter().map(|name| format!("{name} IS ?")).collect()
        } else {
            keys.iter()
                .map(|(_, at)| format!("{} IS ?", listed[*at]))
                .collect()
        };
        let identity: Vec<Value> = if keys.is_empty() {
            row.clone()
        } else {
            keys.iter().map(|(_, at)| row[*at].clone()).collect()
        };
        let values = new.into_iter().map(|(_, text)| Value::Text(text));
        tx.execute(
            &format!(
                "UPDATE {table} SET {} WHERE {}",
                set.join(", "),
                of_row.join(" AND ")
            ),
            params_from_iter(values.chain(identity)),
        )?;
        changed += 1;
    }
    Ok(changed)
}

struct Spelling {
    from: String,
    to: String,
}

struct Written {
    plain: Vec<Spelling>,
    in_json: Vec<Spelling>,
}

impl Written {
    fn of(moved: &[MovedFolder]) -> Written {
        let spelled = |spell: fn(&Path) -> String| {
            let mut all: Vec<Spelling> = moved
                .iter()
                .map(|folder| Spelling {
                    from: spell(&folder.from),
                    to: spell(&folder.to),
                })
                .collect();
            all.sort_by_key(|spelling| std::cmp::Reverse(spelling.from.len()));
            all
        };
        Written {
            plain: spelled(|path| path.to_string_lossy().into_owned()),
            in_json: spelled(json_spelling),
        }
    }

    fn moves_nothing(&self) -> bool {
        self.plain
            .iter()
            .all(|spelling| spelling.from == spelling.to)
    }

    fn moved(&self, text: &str) -> Option<String> {
        let names_one = |spellings: &[Spelling]| {
            spellings
                .iter()
                .any(|spelling| text.contains(&spelling.from))
        };
        if !names_one(&self.plain) && !names_one(&self.in_json) {
            return None;
        }
        let is_json = text.starts_with(['{', '[', '"'])
            && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok();
        let new = replaced(text, if is_json { &self.in_json } else { &self.plain });
        (new != text).then_some(new)
    }
}

fn json_spelling(path: &Path) -> String {
    let quoted = serde_json::Value::from(path.to_string_lossy()).to_string();
    quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(&quoted)
        .to_owned()
}

fn replaced(text: &str, longest_first: &[Spelling]) -> String {
    let mut new = String::with_capacity(text.len());
    let mut rest = text;
    let mut before = None;
    while let Some(next) = rest.chars().next() {
        let found = longest_first
            .iter()
            .find(|spelling| {
                rest.strip_prefix(spelling.from.as_str())
                    .is_some_and(ends_a_name)
            })
            .filter(|_| before.is_none_or(|before| !is_of_a_name(before) && before != '~'));
        match found {
            Some(spelling) => {
                new.push_str(&spelling.to);
                rest = &rest[spelling.from.len()..];
                before = spelling.from.chars().next_back();
            }
            None => {
                new.push(next);
                rest = &rest[next.len_utf8()..];
                before = Some(next);
            }
        }
    }
    new
}

fn is_of_a_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

fn ends_a_name(after: &str) -> bool {
    let mut after = after.trim_start_matches('.').chars();
    after.next().is_none_or(|next| !is_of_a_name(next))
}

pub(crate) fn sessions_from(conn: &Connection) -> Option<Uuid> {
    let stored: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [SESSIONS_FROM_KEY],
            |row| row.get(0),
        )
        .ok()?;
    Uuid::parse_str(&stored).ok()
}

#[cfg(test)]
mod tests;
