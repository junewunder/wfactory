use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row, ToSql, params};
use serde_json::{Number, Value};
use tracing::Level;

use crate::tables::Described;
use crate::{Error, functions, tables, unprepared};

pub struct Reader {
    conn: Connection,
    now_micros: Option<i64>,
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
        functions::add_local_time(&conn)?;
        Ok(Reader {
            conn,
            now_micros: None,
        })
    }

    pub fn with_ago_counted_from(self, now_micros: i64) -> Reader {
        Reader {
            now_micros: Some(now_micros),
            ..self
        }
    }

    pub fn tables(&self) -> Result<Vec<Described>, Error> {
        tables::described(&self.conn)
    }

    pub fn tables_called(&self, name: &str) -> Result<Vec<Described>, Error> {
        let tables = self.tables()?;
        let called: Vec<Described> = tables
            .iter()
            .filter(|table| table.is_called(name))
            .cloned()
            .collect();
        if called.is_empty() {
            return Err(Error::NoTable {
                name: name.to_owned(),
                there_are: unprepared::closest_names(name, &tables),
            });
        }
        Ok(called)
    }

    pub fn events(&self, filter: &Filter) -> Result<Vec<EventRow>, Error> {
        let levels = levels_at_or_above(filter.level);
        let (sql, asked) = asks_for(filter, &levels);
        let mut rows = self
            .conn
            .prepare(&sql)?
            .query_map(&*asked, event_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn query(&self, sql: &str) -> Result<Table, Error> {
        if let Some(now_micros) = self.now_micros {
            functions::add_ago(&self.conn, now_micros, sql)?;
        }
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|error| unprepared::with_what_exists(&self.conn, sql, error))?;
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

const SPANS_ABOUT_THE_UNIT: &str = "WITH RECURSIVE about_unit(id) AS (
  SELECT id FROM span WHERE COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')) = :unit
  UNION SELECT span.id FROM span JOIN about_unit ON span.parent = about_unit.id
) ";
const ABOUT_THE_UNIT: &str = "((json_extract(fields, '$.machine') IN ('unit', 'task')
    AND json_extract(fields, '$.id') = :unit)
  OR COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')) = :unit
  OR span IN (SELECT id FROM about_unit))";
const ABOUT_THE_JOB: &str =
    "(json_extract(fields, '$.machine') = 'job' AND json_extract(fields, '$.id') = :job)";

type Asked<'a> = Vec<(&'static str, &'a dyn ToSql)>;

fn asks_for<'a>(filter: &'a Filter, levels: &'a Option<String>) -> (String, Asked<'a>) {
    let given: [(&'static str, Option<&dyn ToSql>, &'static str); 6] = [
        (
            ":name",
            filter.name.as_ref().map(|name| name as _),
            "name = :name",
        ),
        (
            ":since",
            filter.since_micros.as_ref().map(|at| at as _),
            "at >= :since",
        ),
        (
            ":until",
            filter.until_micros.as_ref().map(|at| at as _),
            "at <= :until",
        ),
        (
            ":levels",
            levels.as_ref().map(|levels| levels as _),
            "instr(:levels, ',' || level || ',') > 0",
        ),
        (
            ":unit",
            filter.unit.as_ref().map(|unit| unit as _),
            ABOUT_THE_UNIT,
        ),
        (
            ":job",
            filter.job.as_ref().map(|job| job as _),
            ABOUT_THE_JOB,
        ),
    ];
    let mut asked: Asked<'a> = vec![(":limit", &filter.limit)];
    let mut holds = Vec::new();
    for (name, value, condition) in given {
        if let Some(value) = value {
            asked.push((name, value));
            holds.push(condition);
        }
    }
    let spans = filter.unit.map_or("", |_| SPANS_ABOUT_THE_UNIT);
    let wanted = if holds.is_empty() {
        String::new()
    } else {
        format!("WHERE {} ", holds.join(" AND "))
    };
    let sql = format!(
        "{spans}SELECT id, at, level, target, name, span, invocation, fields FROM event {wanted}ORDER BY at DESC, id DESC LIMIT :limit"
    );
    (sql, asked)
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

    use super::{Filter, asks_for, levels_at_or_above};

    #[test]
    fn events_of_one_name_are_found_by_the_index_and_never_by_reading_the_whole_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = crate::schema::open(&dir.path().join("log.db")).unwrap();
        let named = Filter {
            name: Some(String::from("issue.taken")),
            limit: u32::MAX,
            ..Filter::default()
        };
        let since = Filter {
            since_micros: Some(1),
            ..named.clone()
        };
        let narrowed = Filter {
            until_micros: Some(2),
            level: Some(Level::WARN),
            unit: Some(3),
            job: Some(4),
            ..since.clone()
        };
        for filter in [named, since, narrowed] {
            let levels = levels_at_or_above(filter.level);
            let (sql, asked) = asks_for(&filter, &levels);
            let plan: Vec<String> = log
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(&*asked, |row| row.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                plan.iter()
                    .any(|step| step.starts_with("SEARCH event USING INDEX event_name (name=?"))
                    && !plan.iter().any(|step| step.starts_with("SCAN event")),
                "status reads the log by name four times, and a scan of a cold log of 500 MB took over a minute on a busy machine: {plan:#?}"
            );
        }
    }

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
