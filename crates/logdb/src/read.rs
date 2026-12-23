use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row, params};
use serde_json::{Number, Value};
use tracing::Level;

use crate::Error;

pub struct Reader {
    conn: Connection,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub name: Option<String>,
    pub unit: Option<i64>,
    pub job: Option<i64>,
    pub since_micros: Option<i64>,
    pub until_micros: Option<i64>,
    pub level: Option<Level>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub id: i64,
    pub at_micros: i64,
    pub level: String,
    pub target: String,
    pub name: String,
    pub span: Option<i64>,
    pub invocation: String,
    pub fields: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

const LEVELS: [Level; 5] = [
    Level::ERROR,
    Level::WARN,
    Level::INFO,
    Level::DEBUG,
    Level::TRACE,
];

fn levels_at_or_above(level: Option<Level>) -> Option<String> {
    let level = level?;
    let names: Vec<&str> = LEVELS
        .iter()
        .filter(|candidate| **candidate <= level)
        .map(Level::as_str)
        .collect();
    Some(format!(",{},", names.join(",")))
}

impl Reader {
    pub fn open(log: &Path, state: Option<&Path>) -> Result<Reader, Error> {
        let mut conn = Connection::open_with_flags(
            log,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_handler(Some(os::retry_while_busy))?;
        if let Some(state) = state {
            let state = state
                .to_str()
                .ok_or_else(|| Error::PathNotUtf8(state.to_path_buf()))?;
            conn.execute("ATTACH DATABASE ?1 AS state", params![state])?;
        }
        Ok(Reader { conn })
    }

    pub fn events(&self, filter: &Filter) -> Result<Vec<EventRow>, Error> {
        let mut rows = self
            .conn
            .prepare(
                "WITH RECURSIVE about_unit(id) AS (
                   SELECT id FROM span WHERE ?2 IS NOT NULL AND COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')) = ?2
                   UNION SELECT span.id FROM span JOIN about_unit ON span.parent = about_unit.id
                 )
                 SELECT id, at, level, target, name, span, invocation, fields FROM event
                 WHERE (?1 IS NULL OR name = ?1)
                   AND (?2 IS NULL OR (json_extract(fields, '$.machine') IN ('unit', 'task')
                                       AND json_extract(fields, '$.id') = ?2)
                                   OR COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')) = ?2
                                   OR span IN (SELECT id FROM about_unit))
                   AND (?6 IS NULL OR (json_extract(fields, '$.machine') = 'job'
                                       AND json_extract(fields, '$.id') = ?6))
                   AND (?3 IS NULL OR at >= ?3)
                   AND (?7 IS NULL OR at <= ?7)
                   AND (?4 IS NULL OR instr(?4, ',' || level || ',') > 0)
                 ORDER BY at DESC, id DESC
                 LIMIT ?5",
            )?
            .query_map(
                params![
                    filter.name,
                    filter.unit,
                    filter.since_micros,
                    levels_at_or_above(filter.level),
                    filter.limit,
                    filter.job,
                    filter.until_micros
                ],
                event_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn query(&self, sql: &str) -> Result<Table, Error> {
        let mut statement = self.conn.prepare(sql)?;
        let columns: Vec<String> = statement.column_names().map(String::from).collect();
        let width = columns.len();
        let rows = statement
            .query_map([], |row| {
                (0..width)
                    .map(|column| row.get_ref(column).map(json))
                    .collect::<Result<Vec<_>, _>>()
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Table { columns, rows })
    }
}

fn event_row(row: &Row<'_>) -> rusqlite::Result<EventRow> {
    let fields: String = row.get(7)?;
    Ok(EventRow {
        id: row.get(0)?,
        at_micros: row.get(1)?,
        level: row.get(2)?,
        target: row.get(3)?,
        name: row.get(4)?,
        span: row.get(5)?,
        invocation: row.get(6)?,
        fields: serde_json::from_str(&fields).unwrap_or(Value::String(fields)),
    })
}

fn json(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(integer) => Value::from(integer),
        ValueRef::Real(real) => Number::from_f64(real).map_or(Value::Null, Value::Number),
        ValueRef::Text(text) => Value::String(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(blob) => {
            Value::String(blob.iter().map(|byte| format!("{byte:02x}")).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use tracing::Level;

    use super::levels_at_or_above;

    #[test]
    fn a_level_takes_itself_and_everything_more_severe() {
        assert_eq!(levels_at_or_above(None), None);
        assert_eq!(
            levels_at_or_above(Some(Level::WARN)).as_deref(),
            Some(",ERROR,WARN,")
        );
        assert_eq!(
            levels_at_or_above(Some(Level::TRACE)).as_deref(),
            Some(",ERROR,WARN,INFO,DEBUG,TRACE,")
        );
    }
}
