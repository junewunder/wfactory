use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::questions::question_id;
use crate::{Error, Need, Needed, On, QuestionId, Resolved, TaskId, Tracker, load, parse};

const NEED_COLUMNS: &str = "need.task, need.on_task, needed.title, needed.state, need.on_question, question.name, question.title, question.resolution";

const NEED_JOINS: &str = "need LEFT JOIN task AS needed ON needed.id = need.on_task LEFT JOIN question ON question.id = need.on_question";

impl Tracker<'_> {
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
            On::Question(question) => match question_id(change.sql(), question)? {
                Some(question) => change.sql().execute(
                    "DELETE FROM need WHERE task = ?1 AND on_question = ?2",
                    params![id.0, question.0],
                )?,
                None => 0,
            },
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

    pub fn on_its_way(&self) -> Result<u32, Error> {
        let count: i64 = self.store.sql().query_row(
            &format!(
                "SELECT count(*) FROM task WHERE (({CLAIMABLE}) OR {IN_FLIGHT}) AND NOT {WAITING_ON_BROKEN_BASE}"
            ),
            [],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}

pub(crate) const CLAIMABLE: &str = "state = 'queued' AND id NOT IN (SELECT task FROM unmet_need)";

pub(crate) const IN_FLIGHT: &str = "state IN ('claimed', 'ready_to_land', 'landing', 'recalling')";

pub(crate) const WAITING_ON_BROKEN_BASE: &str = "(state = 'ready_to_land' AND candidate IN (SELECT id FROM candidate WHERE broken_base IS NOT NULL))";

pub(crate) fn insert_need(conn: &Connection, id: TaskId, on: &On) -> Result<(), Error> {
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
        On::Question(question) => {
            let found = question_id(conn, question)?
                .ok_or_else(|| Error::NoSuchQuestion(question.clone()))?;
            ("on_question", found.0)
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
    on_question: Option<i64>,
    question_name: Option<String>,
    question_title: Option<String>,
    resolution: Option<String>,
}

impl NeedRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<NeedRow> {
        Ok(NeedRow {
            task: row.get(0)?,
            on_task: row.get(1)?,
            task_title: row.get(2)?,
            task_state: row.get(3)?,
            on_question: row.get(4)?,
            question_name: row.get(5)?,
            question_title: row.get(6)?,
            resolution: row.get(7)?,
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
            _ => {
                let id = QuestionId(self.on_question.unwrap_or_default());
                Needed::Question {
                    id,
                    resolved: self
                        .resolution
                        .as_deref()
                        .map(|resolution| resolved(id, resolution))
                        .transpose()?,
                    name: self.question_name,
                    title: self.question_title.unwrap_or_default(),
                }
            }
        };
        Ok(Need {
            task,
            met: on.met(),
            on,
        })
    }
}

pub(crate) fn resolved(id: QuestionId, resolution: &str) -> Result<Resolved, Error> {
    match resolution {
        "answered" => Ok(Resolved::Answered),
        "withdrawn" => Ok(Resolved::Withdrawn),
        other => Err(Error::CorruptQuestion {
            id,
            column: "resolution",
            value: other.to_owned(),
        }),
    }
}
