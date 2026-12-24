use std::path::Path;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use super::{DATABASE_FILE, table};
use crate::logging::log_path;
use crate::output::{Output, Render};

pub(super) fn show_log(
    filter: logdb::Filter,
    since: Option<SignedDuration>,
    sql: Option<&str>,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    if let (Some(_), Some(from)) = (sql, since_moment(now, since)?) {
        anyhow::bail!(
            "--sql runs its query as written, so --since cannot narrow it: leave out --since and write the time into the query, as {}; the log counts in microseconds and the state in milliseconds",
            conditions_from(from)
        );
    }
    let state = state_dir.join(DATABASE_FILE);
    let log = log_path(state_dir);
    let reader = logdb::Reader::open(&log, state.exists().then_some(state.as_path()))
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    match sql {
        Some(sql) => out.show(&QueryRows(reader.query(sql)?)),
        None => {
            let filter = logdb::Filter {
                since_micros: since_micros(now, since)?,
                ..filter
            };
            out.show(&EventTable(
                reader
                    .events(&filter)?
                    .into_iter()
                    .map(LoggedEvent::from)
                    .collect(),
            ))
        }
    }
}

fn since_moment(
    now: Timestamp,
    since: Option<SignedDuration>,
) -> anyhow::Result<Option<Timestamp>> {
    since
        .map(|since| {
            now.checked_sub(since)
                .with_context(|| format!("--since {since} reaches before any time wf can name"))
        })
        .transpose()
}

pub fn since_micros(now: Timestamp, since: Option<SignedDuration>) -> anyhow::Result<Option<i64>> {
    Ok(since_moment(now, since)?.map(Timestamp::as_microsecond))
}

fn conditions_from(from: Timestamp) -> String {
    let (micros, millis) = (from.as_microsecond(), from.as_millisecond());
    [
        ("event", "at", micros),
        ("transition", "at", micros),
        ("span", "opened_at", micros),
        ("command", "opened_at", micros),
        ("state.unit", "created_at", millis),
        ("state.job", "launched_at", millis),
        ("state.transition", "at", millis),
    ]
    .map(|(table, column, from)| format!("`{column} >= {from}` on {table}"))
    .join(", ")
}

#[derive(Debug, Serialize)]
struct LoggedEvent {
    id: i64,
    at: Timestamp,
    level: String,
    name: String,
    target: String,
    span: Option<i64>,
    invocation: String,
    fields: Value,
}

impl From<logdb::EventRow> for LoggedEvent {
    fn from(row: logdb::EventRow) -> LoggedEvent {
        LoggedEvent {
            id: row.id,
            at: Timestamp::from_microsecond(row.at_micros).unwrap_or(Timestamp::UNIX_EPOCH),
            level: row.level,
            name: row.name,
            target: row.target,
            span: row.span,
            invocation: row.invocation,
            fields: row.fields,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct EventTable(Vec<LoggedEvent>);

impl Render for EventTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("TIME"),
            String::from("LEVEL"),
            String::from("NAME"),
            String::from("FIELDS"),
        ]];
        for event in &self.0 {
            rows.push([
                event.at.to_string(),
                event.level.clone(),
                event.name.clone(),
                event.fields.to_string(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug)]
struct QueryRows(logdb::Table);

impl Serialize for QueryRows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.rows.iter().map(|row| {
            self.0
                .columns
                .iter()
                .cloned()
                .zip(row.iter().cloned())
                .collect::<Map<String, Value>>()
        }))
    }
}

impl Render for QueryRows {
    fn human(&self) -> String {
        let mut rows = vec![self.0.columns.clone()];
        for row in &self.0.rows {
            rows.push(
                row.iter()
                    .map(|value| match value {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            );
        }
        table(&rows)
    }
}
