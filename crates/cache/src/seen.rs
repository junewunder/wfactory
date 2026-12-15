use machines::entry::State;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::Error;
use crate::row::{ENTRY_COLUMNS, EntryRow, Input, entry_row, last_named, read_raw};

pub fn entries_in(conn: &Connection, state: Option<State>) -> Result<Vec<EntryRow>, Error> {
    let state = state.map(|state| state.to_string());
    conn.prepare(&format!(
        "SELECT {ENTRY_COLUMNS} FROM cache_entry WHERE ?1 IS NULL OR state = ?1
         ORDER BY name IS NULL, name, used_at DESC, id DESC"
    ))?
    .query_map(params![state], read_raw)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(entry_row)
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Changed {
    Differs { was: Input, now: Input },
    Added { now: Input },
    Dropped { was: Input },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Why {
    pub newest: EntryRow,
    pub last_entry: Option<EntryRow>,
    pub changed: Vec<Changed>,
}

pub fn why(conn: &Connection, name: &str) -> Result<Option<Why>, Error> {
    let mut named = last_named(conn, name)?.into_iter();
    let Some(newest) = named.next() else {
        return Ok(None);
    };
    let others: Vec<EntryRow> = named.collect();
    let last_entry = others
        .iter()
        .find(|row| row.state == State::Published)
        .or(others.first())
        .cloned();
    let changed = match (
        &newest.recorded,
        last_entry.as_ref().and_then(|row| row.recorded.as_ref()),
    ) {
        (Some(now), Some(was)) => changed_inputs(&was.inputs, &now.inputs),
        _ => Vec::new(),
    };
    Ok(Some(Why {
        newest,
        last_entry,
        changed,
    }))
}

fn same_input(left: &Input, right: &Input) -> bool {
    left.kind == right.kind && left.name == right.name
}

fn changed_inputs(was: &[Input], now: &[Input]) -> Vec<Changed> {
    let mut left: Vec<&Input> = was.iter().collect();
    let mut unmatched: Vec<&Input> = Vec::new();
    for input in now {
        match left
            .iter()
            .position(|old| same_input(old, input) && old.digest == input.digest)
        {
            Some(at) => {
                left.remove(at);
            }
            None => unmatched.push(input),
        }
    }
    let mut changed = Vec::new();
    for input in unmatched {
        match left.iter().position(|old| same_input(old, input)) {
            Some(at) => changed.push(Changed::Differs {
                was: left.remove(at).clone(),
                now: input.clone(),
            }),
            None => changed.push(Changed::Added { now: input.clone() }),
        }
    }
    changed.extend(
        left.into_iter()
            .map(|old| Changed::Dropped { was: old.clone() }),
    );
    changed
}
