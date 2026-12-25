use std::fmt::{self, Display, Formatter};
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use tracker::{AT_BASE_STEP, GATE_BASE_STEP};

const LATEST: &str = "SELECT unit, attempt, seq, kind, input FROM effect
    ORDER BY result IS NOT NULL, id DESC LIMIT 1";

const ASKED_FOR_THIS_RUN: &str = "SELECT kind, input, result FROM effect
    WHERE unit = ?1 AND attempt = ?2 AND seq < ?3
        AND kind NOT IN ('base_workspace', 'build', 'check', 'check_pause')
    ORDER BY seq DESC LIMIT 1";

pub struct Step {
    pub unit: i64,
    pub attempt: u32,
    seq: u32,
    pub kind: String,
    input: Value,
}

impl Step {
    pub fn latest(db: &Path) -> Option<Step> {
        let sql = opened(db)?;
        sql.query_row(LATEST, [], |row| {
            Ok(Step {
                unit: row.get(0)?,
                attempt: row.get(1)?,
                seq: row.get(2)?,
                kind: row.get(3)?,
                input: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default(),
            })
        })
        .optional()
        .ok()?
    }

    pub fn commit(&self) -> Option<&str> {
        self.input.get("commit").and_then(Value::as_str)
    }

    pub fn judges_the_base(&self, db: &Path) -> bool {
        let Some(commit) = self.commit() else {
            return false;
        };
        let asked = opened(db).and_then(|sql| {
            let position = (self.unit, self.attempt, self.seq);
            sql.query_row(ASKED_FOR_THIS_RUN, position, |row| {
                let read = |text: String| serde_json::from_str(&text).unwrap_or_default();
                Ok((
                    row.get(0)?,
                    read(row.get(1)?),
                    read(row.get::<_, Option<String>>(2)?.unwrap_or_default()),
                ))
            })
            .optional()
            .ok()?
        });
        let Some((kind, input, result)): Option<(String, Value, Value)> = asked else {
            return false;
        };
        match kind.as_str() {
            AT_BASE_STEP => input["commit"] == commit,
            GATE_BASE_STEP => result["base"] == commit && input["commit"] != commit,
            _ => false,
        }
    }

    pub fn told(db: &Path) -> String {
        Step::latest(db).map_or_else(
            || String::from("no step of any unit yet"),
            |step| step.to_string(),
        )
    }
}

impl Display for Step {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unit {} at attempt {}, step {}: {}",
            self.unit,
            self.attempt,
            self.seq + 1,
            self.kind
        )?;
        match commands_in(&self.input).first() {
            Some((name, _)) => write!(f, " {name:?}"),
            None => Ok(()),
        }
    }
}

pub fn commands_in(input: &Value) -> Vec<(String, Vec<String>)> {
    let below = |values: &mut dyn Iterator<Item = &Value>| values.flat_map(commands_in).collect();
    match input {
        Value::Array(items) => below(&mut items.iter()),
        Value::Object(fields) => {
            let command = fields.get("command").and_then(Value::as_array);
            match (fields.get("name").and_then(Value::as_str), command) {
                (Some(name), Some(command)) => {
                    let words = command.iter().filter_map(Value::as_str);
                    vec![(name.to_owned(), words.map(str::to_owned).collect())]
                }
                _ => below(&mut fields.values()),
            }
        }
        _ => Vec::new(),
    }
}

fn opened(db: &Path) -> Option<Connection> {
    let mut sql = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    sql.busy_handler(Some(os::retry_while_busy)).ok()?;
    Some(sql)
}

pub fn name_of(db: &Path, command: &[String]) -> Option<String> {
    let sql = opened(db)?;
    let mut inputs = sql
        .prepare(
            "SELECT input FROM effect WHERE result IS NULL
             UNION ALL SELECT checks FROM candidate WHERE landed IS NULL AND refusal IS NULL",
        )
        .ok()?;
    let inputs = inputs
        .query_map([], |row| row.get::<_, String>(0))
        .ok()?
        .filter_map(Result::ok);
    inputs
        .filter_map(|input| serde_json::from_str(&input).ok())
        .flat_map(|input: Value| commands_in(&input))
        .find(|(_, words)| words == command)
        .map(|(name, _)| name)
}
