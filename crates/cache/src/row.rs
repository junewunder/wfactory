use jiff::Timestamp;
use machines::Machine;
use machines::entry::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use store::Change;

use crate::Error;
use crate::key::PAGE_INPUT;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessWriter {
    pub pid: u32,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Builder {
    Step(i64),
    Process(ProcessWriter),
}

impl Builder {
    pub fn step(&self) -> Option<i64> {
        match self {
            Builder::Step(effect) => Some(*effect),
            Builder::Process(_) => None,
        }
    }

    fn as_json(&self) -> serde_json::Value {
        match self {
            Builder::Step(effect) => json!({ "step": effect }),
            Builder::Process(writer) => json!({ "process": writer }),
        }
    }
}

impl std::fmt::Display for Builder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Builder::Step(effect) => write!(f, "step {effect}"),
            Builder::Process(writer) => write!(f, "process {}", writer.pid),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Content,
    Entry,
    Value,
    Path,
}

impl InputKind {
    pub fn hashed_by_wf(self) -> bool {
        match self {
            InputKind::Content | InputKind::Entry => true,
            InputKind::Value | InputKind::Path => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    Fenced,
    HashedByWf,
    PartlyStated,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub kind: InputKind,
    pub name: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredInputs {
    fenced: bool,
    inputs: Vec<Input>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub name: String,
    pub fenced: bool,
    pub inputs: Vec<Input>,
}

impl Recorded {
    pub fn trust(&self) -> Trust {
        if self.fenced {
            Trust::Fenced
        } else if self.inputs.iter().all(|input| input.kind.hashed_by_wf()) {
            Trust::HashedByWf
        } else {
            Trust::PartlyStated
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRow {
    pub id: i64,
    pub key: String,
    pub state: State,
    pub builder: Option<Builder>,
    pub used_at: Option<Timestamp>,
    pub recorded: Option<Recorded>,
}

impl EntryRow {
    #[doc = "The number of the page, for an entry that holds a page of many small results."]
    pub fn page(&self) -> Option<&str> {
        let last = self.recorded.as_ref()?.inputs.last()?;
        (last.name == PAGE_INPUT).then_some(last.shown.as_deref())?
    }

    pub(crate) fn beside_its_page(&self) -> Option<&[Input]> {
        let inputs = self.recorded.as_ref()?.inputs.as_slice();
        match self.page() {
            Some(_) => inputs.split_last().map(|(_, rest)| rest),
            None => Some(inputs),
        }
    }
}

pub const ENTRY_COLUMNS: &str = "id, key, state, builder, writer, used_at, name, inputs";

type RawRow = (
    i64,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

pub fn read_raw(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

pub fn entry_row(raw: RawRow) -> Result<EntryRow, Error> {
    let (id, key, state, builder, writer, used_at, name, inputs) = raw;
    let corrupt = |column: &'static str, value: String| {
        Error::Store(store::Error::Corrupt {
            table: "cache_entry",
            id,
            column,
            value,
        })
    };
    let builder = match (builder, writer) {
        (Some(effect), None) => Some(Builder::Step(effect)),
        (None, Some(writer)) => Some(Builder::Process(
            serde_json::from_str(&writer).map_err(|_| corrupt("writer", writer.clone()))?,
        )),
        (None, None) => None,
        (Some(effect), Some(_)) => return Err(corrupt("builder", effect.to_string())),
    };
    let recorded = match (name, inputs) {
        (Some(name), Some(inputs)) => {
            let stored: StoredInputs =
                serde_json::from_str(&inputs).map_err(|_| corrupt("inputs", inputs.clone()))?;
            Some(Recorded {
                name,
                fenced: stored.fenced,
                inputs: stored.inputs,
            })
        }
        _ => None,
    };
    Ok(EntryRow {
        id,
        key,
        state: state.parse().map_err(|_| corrupt("state", state.clone()))?,
        builder,
        used_at: used_at
            .map(|at| {
                Timestamp::from_millisecond(at).map_err(|_| corrupt("used_at", at.to_string()))
            })
            .transpose()?,
        recorded,
    })
}

pub fn entry_of(conn: &Connection, key: &str) -> Result<Option<EntryRow>, Error> {
    conn.query_row(
        &format!("SELECT {ENTRY_COLUMNS} FROM cache_entry WHERE key = ?1"),
        params![key],
        read_raw,
    )
    .optional()?
    .map(entry_row)
    .transpose()
}

pub fn last_claimed_at(conn: &Connection, key: &str) -> Result<Option<Timestamp>, Error> {
    let at: Option<i64> = conn
        .query_row(
            "SELECT transition.at FROM transition JOIN cache_entry ON cache_entry.id = transition.subject
             WHERE transition.machine = ?1 AND transition.event = ?2 AND cache_entry.key = ?3
             ORDER BY transition.id DESC LIMIT 1",
            params![State::NAME, Event::Claim.to_string(), key],
            |row| row.get(0),
        )
        .optional()?;
    at.map(|at| {
        Timestamp::from_millisecond(at).map_err(|_| {
            Error::Store(store::Error::Corrupt {
                table: "transition",
                id: 0,
                column: "at",
                value: at.to_string(),
            })
        })
    })
    .transpose()
}

pub fn state_of(conn: &Connection, key: &str) -> Result<State, Error> {
    Ok(entry_of(conn, key)?.map_or(State::INITIAL, |row| row.state))
}

pub fn last_named(conn: &Connection, name: &str) -> Result<Vec<EntryRow>, Error> {
    conn.prepare(&format!(
        "SELECT {ENTRY_COLUMNS} FROM cache_entry WHERE name = ?1
         ORDER BY (SELECT max(transition.at) FROM transition WHERE transition.machine = ?2 AND transition.event = ?3 AND transition.subject = cache_entry.id) DESC, id DESC"
    ))?
    .query_map(
        params![name, State::NAME, Event::Claim.to_string()],
        read_raw,
    )?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(entry_row)
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryChange {
    Claim { by: Builder },
    Publish { by: Builder },
    Fail { by: Builder },
    BuilderLost { of: Builder },
    Prune { unused_since: Timestamp },
}

impl EntryChange {
    fn event(&self) -> Event {
        match self {
            EntryChange::Claim { .. } => Event::Claim,
            EntryChange::Publish { .. } => Event::Publish,
            EntryChange::Fail { .. } => Event::Fail,
            EntryChange::BuilderLost { .. } => Event::BuilderLost,
            EntryChange::Prune { .. } => Event::Prune,
        }
    }

    fn holds(&self, row: Option<&EntryRow>) -> bool {
        let state = row.map_or(State::INITIAL, |row| row.state);
        let builder = row.and_then(|row| row.builder.as_ref());
        match self {
            EntryChange::Claim { .. } => state == State::Absent,
            EntryChange::Publish { by } | EntryChange::Fail { by } => {
                state == State::Building && builder == Some(by)
            }
            EntryChange::BuilderLost { of } => state == State::Building && builder == Some(of),
            EntryChange::Prune { unused_since } => {
                state == State::Published
                    && row
                        .and_then(|row| row.used_at)
                        .is_some_and(|used| used < *unused_since)
            }
        }
    }
}

pub fn record_inputs(change: &Change<'_>, key: &str, recorded: &Recorded) -> Result<(), Error> {
    let inputs = serde_json::to_string(&StoredInputs {
        fenced: recorded.fenced,
        inputs: recorded.inputs.clone(),
    })?;
    match entry_of(change.sql(), key)? {
        None => {
            change.sql().execute(
                "INSERT INTO cache_entry (key, state, name, inputs) VALUES (?1, ?2, ?3, ?4)",
                params![key, State::INITIAL.to_string(), recorded.name, inputs],
            )?;
        }
        Some(row) if row.recorded.is_none() => {
            change.sql().execute(
                "UPDATE cache_entry SET name = ?1, inputs = ?2 WHERE id = ?3",
                params![recorded.name, inputs, row.id],
            )?;
        }
        Some(_) => {}
    }
    Ok(())
}

pub fn change_entry(
    change: &mut Change<'_>,
    key: &str,
    asked: EntryChange,
    actor: &str,
    note: &str,
    now: Timestamp,
) -> Result<Option<State>, Error> {
    let row = entry_of(change.sql(), key)?;
    if !asked.holds(row.as_ref()) {
        return Ok(None);
    }
    let id = match &row {
        Some(row) => row.id,
        None => {
            change.sql().execute(
                "INSERT INTO cache_entry (key, state) VALUES (?1, ?2)",
                params![key, State::INITIAL.to_string()],
            )?;
            change.sql().last_insert_rowid()
        }
    };
    let from = row.as_ref().map_or(State::INITIAL, |row| row.state);
    let builder = match &asked {
        EntryChange::Claim { by } | EntryChange::Publish { by } | EntryChange::Fail { by } => {
            Some(by.clone())
        }
        EntryChange::BuilderLost { of } => Some(of.clone()),
        EntryChange::Prune { .. } => row.as_ref().and_then(|row| row.builder.clone()),
    };
    let to = change.transition(
        id,
        from,
        asked.event(),
        actor,
        note,
        json!({ "key": key, "builder": builder.as_ref().map(Builder::as_json) }),
        now,
    )?;
    let (kept_builder, used_at) = match to {
        State::Absent => (None, None),
        State::Building => (builder, None),
        State::Published => (builder, Some(now.as_millisecond())),
    };
    let (step, writer) = match &kept_builder {
        Some(Builder::Step(effect)) => (Some(*effect), None),
        Some(Builder::Process(writer)) => (None, Some(serde_json::to_string(writer)?)),
        None => (None, None),
    };
    change.sql().execute(
        "UPDATE cache_entry SET state = ?1, builder = ?2, writer = ?3, used_at = ?4 WHERE id = ?5",
        params![to.to_string(), step, writer, used_at, id],
    )?;
    Ok(Some(to))
}

pub fn used(conn: &Connection, key: &str, now: Timestamp) -> Result<Option<Builder>, Error> {
    let found: Option<(Option<i64>, Option<String>)> = conn
        .query_row(
            "UPDATE cache_entry SET used_at = max(used_at, ?2) WHERE key = ?1 AND state = 'published' RETURNING builder, writer",
            params![key, now.as_millisecond()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match found {
        None => None,
        Some((Some(effect), _)) => Some(Builder::Step(effect)),
        Some((None, Some(writer))) => Some(Builder::Process(serde_json::from_str(&writer)?)),
        Some((None, None)) => {
            return Err(Error::Store(store::Error::Corrupt {
                table: "cache_entry",
                id: 0,
                column: "builder",
                value: format!("none for the published key {key}"),
            }));
        }
    })
}
