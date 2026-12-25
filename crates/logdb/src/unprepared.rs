use rusqlite::Connection;

use crate::Error;
use crate::tables::{Described, TimeUnit, described};

const NAMES_A_TIME: [&str; 16] = [
    "at",
    "time",
    "timestamp",
    "ts",
    "date",
    "when",
    "created",
    "started",
    "start",
    "ended",
    "end",
    "finished",
    "launched",
    "updated",
    "since",
    "until",
];

const ENDS_THE_TABLES: [&str; 9] = [
    "select", "where", "group", "order", "having", "limit", "window", "union", "values",
];

enum Missing<'a> {
    Column(&'a str),
    Table(&'a str),
}

impl<'a> Missing<'a> {
    fn said_in(message: &'a str) -> Option<Missing<'a>> {
        let bare = |name: &'a str| {
            let name = name.split(" - should this be").next().unwrap_or(name);
            let name = name.rsplit('.').next().unwrap_or(name);
            name.trim_matches(['"', '`', '[', ']'])
        };
        message
            .strip_prefix("no such column: ")
            .map(|name| Missing::Column(bare(name)))
            .or_else(|| {
                message
                    .strip_prefix("no such table: ")
                    .map(|name| Missing::Table(bare(name)))
            })
    }
}

pub fn with_what_exists(conn: &Connection, sql: &str, error: rusqlite::Error) -> Error {
    let message = match &error {
        rusqlite::Error::SqlInputError { msg, .. } => msg,
        rusqlite::Error::SqliteFailure(_, Some(message)) => message,
        _ => return error.into(),
    };
    let exist = Missing::said_in(message).and_then(|missing| {
        let tables = described(conn).ok()?;
        Some(match missing {
            Missing::Table(name) => there_are(name, &tables),
            Missing::Column(name) => {
                let read = tables_read(sql, &tables);
                if read.is_empty() {
                    there_are(name, &tables)
                } else {
                    columns_of(name, read)
                }
            }
        })
    });
    match exist {
        Some(exist) => Error::Unprepared { error, exist },
        None => error.into(),
    }
}

fn there_are(name: &str, tables: &[Described]) -> String {
    format!(
        "the tables and views are {}; log --tables NAME shows the columns of one",
        closest_names(name, tables)
    )
}

pub fn closest_names(name: &str, tables: &[Described]) -> String {
    let wanted = name.rsplit('.').next().unwrap_or(name);
    let mut tables: Vec<&Described> = tables.iter().collect();
    tables.sort_by_key(|table| apart(wanted, &table.name));
    tables
        .iter()
        .map(|table| table.full_name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn columns_of(wanted: &str, read: Vec<&Described>) -> String {
    let wants_a_time = wanted
        .to_lowercase()
        .split('_')
        .any(|word| NAMES_A_TIME.contains(&word));
    let mut tables: Vec<_> = read
        .into_iter()
        .map(|table| {
            let mut columns: Vec<_> = table
                .columns
                .iter()
                .map(|column| {
                    let is_other_kind = wants_a_time && column.time.is_none();
                    ((is_other_kind, apart(wanted, &column.name)), column)
                })
                .collect();
            columns.sort_by_key(|(far, _)| *far);
            (table, columns)
        })
        .collect();
    tables.sort_by_key(|(_, columns)| columns.first().map(|(far, _)| *far));
    tables
        .iter()
        .map(|(table, columns)| {
            let columns: Vec<String> = columns
                .iter()
                .map(|(_, column)| column.to_string())
                .collect();
            format!("{} has {}", table.full_name(), columns.join(", "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn apart(wanted: &str, name: &str) -> usize {
    strsim::damerau_levenshtein(&wanted.to_lowercase(), &name.to_lowercase())
}

pub fn time_units_read(conn: &Connection, sql: &str) -> Result<Vec<TimeUnit>, Error> {
    let tables = described(conn)?;
    let mut units = Vec::new();
    for column in tables_read(sql, &tables)
        .into_iter()
        .flat_map(|table| &table.columns)
    {
        if let Some(unit) = column.time
            && !units.contains(&unit)
        {
            units.push(unit);
        }
    }
    Ok(units)
}

fn tables_read<'t>(sql: &str, tables: &'t [Described]) -> Vec<&'t Described> {
    let mut read: Vec<&Described> = Vec::new();
    let mut words = words(sql).into_iter().peekable();
    let mut around_the_parenthesis = Vec::new();
    let mut among_tables = false;
    let mut table_is_next = false;
    while let Some(word) = words.next() {
        let Word::Name(first) = word else {
            match word {
                Word::Mark('(') => {
                    around_the_parenthesis.push(among_tables);
                    among_tables = table_is_next;
                }
                Word::Mark(')') => {
                    among_tables = around_the_parenthesis.pop().unwrap_or(false);
                    table_is_next = false;
                }
                Word::Mark(',') => table_is_next = among_tables,
                _ => table_is_next = false,
            }
            continue;
        };
        if ["from", "join"].contains(&first.as_str()) {
            (among_tables, table_is_next) = (true, true);
            continue;
        }
        if ENDS_THE_TABLES.contains(&first.as_str()) {
            (among_tables, table_is_next) = (false, false);
            continue;
        }
        if !std::mem::take(&mut table_is_next) {
            continue;
        }
        let (within, name) = if words.next_if_eq(&Word::Mark('.')).is_some() {
            match words.next() {
                Some(Word::Name(name)) => (Some(first), name),
                _ => continue,
            }
        } else {
            (None, first)
        };
        let found = tables.iter().find(|table| {
            table.name.eq_ignore_ascii_case(&name)
                && within
                    .as_ref()
                    .is_none_or(|within| within == table.database.schema())
        });
        if let Some(found) = found
            && !read.iter().any(|table| std::ptr::eq(*table, found))
        {
            read.push(found);
        }
    }
    read
}

#[derive(Debug, PartialEq, Eq)]
enum Word {
    Name(String),
    Text,
    Mark(char),
}

fn words(sql: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut rest = sql;
    while let Some(first) = rest.chars().next() {
        let after = &rest[first.len_utf8()..];
        let up_to = |end: &str| after.split_once(end).unwrap_or((after, ""));
        rest = match first {
            '\'' => {
                words.push(Word::Text);
                up_to("'").1
            }
            '"' | '`' | '[' => {
                let end = if first == '[' { "]" } else { &rest[..1] };
                let (name, after) = up_to(end);
                words.push(Word::Name(name.to_lowercase()));
                after
            }
            '-' if after.starts_with('-') => up_to("\n").1,
            '/' if after.starts_with('*') => {
                after[1..].split_once("*/").map_or("", |(_, after)| after)
            }
            _ if first.is_alphanumeric() || first == '_' => {
                let end = rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                words.push(Word::Name(rest[..end].to_lowercase()));
                &rest[end..]
            }
            _ => {
                if !first.is_whitespace() {
                    words.push(Word::Mark(first));
                }
                after
            }
        };
    }
    words
}

#[cfg(test)]
mod tests {
    use super::tables_read;
    use crate::tables::{Database, Described};

    #[test]
    fn the_tables_a_query_reads_are_found_wherever_it_names_them() {
        let tables = [
            (Database::Log, "event"),
            (Database::Log, "transition"),
            (Database::State, "transition"),
            (Database::State, "unit"),
        ]
        .map(|(database, name)| Described {
            database,
            name: name.to_owned(),
            is_view: false,
            row: None,
            columns: Vec::new(),
        });
        for (sql, read) in [
            ("select created from event", &["event"][..]),
            ("SELECT event FROM transition", &["transition"]),
            ("SELECT 1 FROM state.transition t", &["state.transition"]),
            ("SELECT 1 FROM \"State\".[Unit]", &["state.unit"]),
            (
                "SELECT 1 FROM main.event e, unit AS u",
                &["event", "state.unit"],
            ),
            (
                "SELECT 1 FROM event e JOIN transition t ON e.id = t.id, unit",
                &["event", "transition", "state.unit"],
            ),
            (
                "SELECT (SELECT max(at) FROM event) FROM (unit) WHERE id IN (1, transition)",
                &["event", "state.unit"],
            ),
            (
                "WITH a AS (SELECT 1 FROM unit) SELECT 1 FROM a -- FROM event\n",
                &["state.unit"],
            ),
            ("SELECT ' FROM event ' /* FROM event */", &[]),
            (
                "SELECT count(*) FROM (SELECT at FROM event WHERE level = 'WARN') e, state.unit u",
                &["event", "state.unit"],
            ),
            (
                "SELECT 1 FROM (SELECT at FROM (SELECT at FROM event LIMIT 1) ORDER BY at), unit",
                &["event", "state.unit"],
            ),
            (
                "SELECT (SELECT max(at) FROM event), unit FROM state.transition",
                &["event", "state.transition"],
            ),
            (
                "SELECT 1 FROM event JOIN state.transition USING (id, unit)",
                &["event", "state.transition"],
            ),
            (
                "SELECT 1 FROM json_each('[]', unit), (event e, state.transition)",
                &["event", "state.transition"],
            ),
        ] {
            let found: Vec<String> = tables_read(sql, &tables)
                .into_iter()
                .map(Described::full_name)
                .collect();
            assert_eq!(found, read, "{sql}");
        }
    }
}
