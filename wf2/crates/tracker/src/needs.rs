use jiff::Timestamp;
use machines::Machine;
use machines::task::State;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    Error, Gate, Need, Needed, NewTask, On, Passed, TaskId, Tracker, is_commit_id, is_gate_name,
    load, parse,
};

const NEED_COLUMNS: &str = "need.task, need.on_task, needed.title, needed.state, gate.name, gate.title, gate.passed_at IS NOT NULL";

const NEED_JOINS: &str = "need LEFT JOIN task AS needed ON needed.id = need.on_task LEFT JOIN gate ON gate.id = need.on_gate";

impl Tracker<'_> {
    pub fn add_task(&mut self, new: &NewTask<'_>, now: Timestamp) -> Result<TaskId, Error> {
        if new.title.is_empty() {
            return Err(Error::EmptyTitle);
        }
        if new.kind.is_empty() {
            return Err(Error::EmptyKind);
        }
        if let Some(commit) = new.starts_from.filter(|commit| !is_commit_id(commit)) {
            return Err(Error::NotACommitId(commit.to_owned()));
        }
        let change = self.begin()?;
        change.sql().execute(
            "INSERT INTO task (title, body, kind, state, created_at, starts_from) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                new.title,
                new.body,
                new.kind,
                State::INITIAL.to_string(),
                now.as_millisecond(),
                new.starts_from
            ],
        )?;
        let id = TaskId(change.sql().last_insert_rowid());
        for on in new.needs {
            insert_need(change.sql(), id, on)?;
        }
        change.commit()?;
        tracing::info!(
            name: "task.added",
            machine = State::NAME,
            id = id.0,
            title = new.title,
            kind = new.kind,
            starts_from = new.starts_from,
            "task.added"
        );
        for on in new.needs {
            tracing::info!(name: "need.added", task = id.0, on = %on, "need.added");
        }
        Ok(id)
    }

    pub fn need(&mut self, id: TaskId, on: &On) -> Result<Vec<Need>, Error> {
        let change = self.begin()?;
        insert_need(change.sql(), id, on)?;
        change.commit()?;
        tracing::info!(name: "need.added", task = id.0, on = %on, "need.added");
        self.needs(id)
    }

    pub fn unneed(&mut self, id: TaskId, on: &On) -> Result<Vec<Need>, Error> {
        let change = self.begin()?;
        load(change.sql(), id)?;
        let removed = match on {
            On::Task(needed) => change.sql().execute(
                "DELETE FROM need WHERE task = ?1 AND on_task = ?2",
                params![id.0, needed.0],
            )?,
            On::Gate(name) => change.sql().execute(
                "DELETE FROM need WHERE task = ?1 AND on_gate = (SELECT id FROM gate WHERE name = ?2)",
                params![id.0, name],
            )?,
        };
        if removed == 0 {
            return Err(Error::NoSuchNeed { id, on: on.clone() });
        }
        change.commit()?;
        tracing::info!(name: "need.removed", task = id.0, on = %on, "need.removed");
        self.needs(id)
    }

    pub fn needs(&self, id: TaskId) -> Result<Vec<Need>, Error> {
        let conn = self.store.sql();
        load(conn, id)?;
        read_needs(
            conn,
            &format!(
                "SELECT {NEED_COLUMNS} FROM {NEED_JOINS} WHERE need.task = ?1 ORDER BY need.id"
            ),
            params![id.0],
        )
    }

    pub fn all_needs(&self) -> Result<Vec<Need>, Error> {
        read_needs(
            self.store.sql(),
            &format!("SELECT {NEED_COLUMNS} FROM {NEED_JOINS} ORDER BY need.task, need.id"),
            [],
        )
    }

    pub fn add_gate(&mut self, name: &str, title: &str, now: Timestamp) -> Result<Gate, Error> {
        if !is_gate_name(name) {
            return Err(Error::BadGateName(name.to_owned()));
        }
        if title.is_empty() {
            return Err(Error::EmptyGateTitle);
        }
        let change = self.begin()?;
        if gate_id(change.sql(), name)?.is_some() {
            return Err(Error::GateExists(name.to_owned()));
        }
        change.sql().execute(
            "INSERT INTO gate (name, title, created_at) VALUES (?1, ?2, ?3)",
            params![name, title, now.as_millisecond()],
        )?;
        let gate = load_gate(change.sql(), name)?;
        change.commit()?;
        tracing::info!(name: "gate.added", gate = name, title, "gate.added");
        Ok(gate)
    }

    pub fn pass_gate(&mut self, name: &str, note: &str, now: Timestamp) -> Result<Gate, Error> {
        if note.is_empty() {
            return Err(Error::EmptyPassNote);
        }
        let change = self.begin()?;
        let before = load_gate(change.sql(), name)?;
        if let Some(passed) = before.passed {
            return Err(Error::AlreadyPassed {
                name: name.to_owned(),
                at: passed.at,
                note: passed.note,
            });
        }
        change.sql().execute(
            "UPDATE gate SET passed_at = ?1, passed_note = ?2 WHERE name = ?3",
            params![now.as_millisecond(), note, name],
        )?;
        let gate = load_gate(change.sql(), name)?;
        change.commit()?;
        tracing::info!(name: "gate.passed", gate = name, note, "gate.passed");
        Ok(gate)
    }

    pub fn on_its_way(&self) -> Result<u32, Error> {
        let count: i64 = self.store.sql().query_row(
            &format!("SELECT count(*) FROM task WHERE ({CLAIMABLE}) OR {IN_FLIGHT}"),
            [],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    pub fn gates(&self) -> Result<Vec<Gate>, Error> {
        let rows: Vec<GateRow> = self
            .store
            .sql()
            .prepare(&format!("SELECT {GATE_COLUMNS} FROM gate ORDER BY id"))?
            .query_map([], GateRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(GateRow::into_gate).collect()
    }
}

pub(crate) const CLAIMABLE: &str = "state = 'queued' AND id NOT IN (SELECT task FROM unmet_need)";

pub(crate) const IN_FLIGHT: &str = "state IN ('claimed', 'ready_to_land', 'landing', 'recalling')";

fn insert_need(conn: &Connection, id: TaskId, on: &On) -> Result<(), Error> {
    let task = load(conn, id)?;
    let (column, target) = match on {
        On::Task(needed) => {
            if *needed == id {
                return Err(Error::NeedsItself {
                    id,
                    title: task.title,
                });
            }
            let needed_task = load(conn, *needed)?;
            if reaches(conn, *needed, id)? {
                return Err(Error::NeedCycle {
                    id,
                    title: task.title,
                    on: *needed,
                    on_title: needed_task.title,
                });
            }
            ("on_task", needed.0)
        }
        On::Gate(name) => {
            let gate = gate_id(conn, name)?.ok_or_else(|| Error::NoSuchGate(name.clone()))?;
            ("on_gate", gate)
        }
    };
    let already = conn
        .query_row(
            &format!("SELECT 1 FROM need WHERE task = ?1 AND {column} = ?2"),
            params![id.0, target],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if already {
        return Err(Error::AlreadyNeeds { id, on: on.clone() });
    }
    conn.execute(
        &format!("INSERT INTO need (task, {column}) VALUES (?1, ?2)"),
        params![id.0, target],
    )?;
    Ok(())
}

fn reaches(conn: &Connection, from: TaskId, to: TaskId) -> Result<bool, Error> {
    Ok(conn
        .query_row(
            "WITH RECURSIVE reach(id) AS (
               SELECT ?1
               UNION
               SELECT need.on_task FROM need JOIN reach ON need.task = reach.id
               WHERE need.on_task IS NOT NULL
             )
             SELECT 1 FROM reach WHERE id = ?2",
            params![from.0, to.0],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn gate_id(conn: &Connection, name: &str) -> Result<Option<i64>, Error> {
    Ok(conn
        .query_row(
            "SELECT id FROM gate WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .optional()?)
}

fn read_needs(
    conn: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<Need>, Error> {
    let rows: Vec<NeedRow> = conn
        .prepare(sql)?
        .query_map(args, NeedRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter().map(NeedRow::into_need).collect()
}

struct NeedRow {
    task: i64,
    on_task: Option<i64>,
    task_title: Option<String>,
    task_state: Option<String>,
    gate_name: Option<String>,
    gate_title: Option<String>,
    gate_passed: bool,
}

impl NeedRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<NeedRow> {
        Ok(NeedRow {
            task: row.get(0)?,
            on_task: row.get(1)?,
            task_title: row.get(2)?,
            task_state: row.get(3)?,
            gate_name: row.get(4)?,
            gate_title: row.get(5)?,
            gate_passed: row.get(6)?,
        })
    }

    fn into_need(self) -> Result<Need, Error> {
        let task = TaskId(self.task);
        let on = match (self.on_task, self.task_title, self.task_state) {
            (Some(on), Some(title), Some(state)) => Needed::Task {
                id: TaskId(on),
                title,
                state: parse(TaskId(on), "state", &state)?,
            },
            _ => Needed::Gate {
                name: self.gate_name.unwrap_or_default(),
                title: self.gate_title.unwrap_or_default(),
                passed: self.gate_passed,
            },
        };
        Ok(Need {
            task,
            met: on.met(),
            on,
        })
    }
}

const GATE_COLUMNS: &str = "name, title, created_at, passed_at, passed_note,
  CASE WHEN passed_at IS NULL THEN (
    SELECT count(*) FROM need JOIN task ON task.id = need.task
    WHERE need.on_gate = gate.id AND task.state NOT IN ('done', 'dropped')
  ) ELSE 0 END";

fn load_gate(conn: &Connection, name: &str) -> Result<Gate, Error> {
    conn.query_row(
        &format!("SELECT {GATE_COLUMNS} FROM gate WHERE name = ?1"),
        params![name],
        GateRow::read,
    )
    .optional()?
    .ok_or_else(|| Error::NoSuchGate(name.to_owned()))?
    .into_gate()
}

struct GateRow {
    name: String,
    title: String,
    created_at: i64,
    passed_at: Option<i64>,
    passed_note: Option<String>,
    waiting: i64,
}

impl GateRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<GateRow> {
        Ok(GateRow {
            name: row.get(0)?,
            title: row.get(1)?,
            created_at: row.get(2)?,
            passed_at: row.get(3)?,
            passed_note: row.get(4)?,
            waiting: row.get(5)?,
        })
    }

    fn into_gate(self) -> Result<Gate, Error> {
        let corrupt = |column: &'static str, value: String| Error::CorruptGate {
            name: self.name.clone(),
            column,
            value,
        };
        let at = |column, ms: i64| {
            Timestamp::from_millisecond(ms).map_err(|_| corrupt(column, ms.to_string()))
        };
        let passed = match (self.passed_at, &self.passed_note) {
            (Some(ms), Some(note)) => Some(Passed {
                at: at("passed_at", ms)?,
                note: note.clone(),
            }),
            (None, None) => None,
            (passed_at, _) => {
                return Err(corrupt(
                    "passed_at",
                    passed_at.map_or_else(|| String::from("NULL"), |ms| ms.to_string()),
                ));
            }
        };
        Ok(Gate {
            created_at: at("created_at", self.created_at)?,
            waiting: u32::try_from(self.waiting)
                .map_err(|_| corrupt("waiting", self.waiting.to_string()))?,
            passed,
            name: self.name,
            title: self.title,
        })
    }
}
