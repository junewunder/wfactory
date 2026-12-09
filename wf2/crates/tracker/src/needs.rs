use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::questions::question_id;
use crate::{Error, Need, Needed, On, QuestionId, Resolved, Tracker, UnitId, load, parse};

const NEED_COLUMNS: &str = "need.unit, need.on_unit, needed.title, needed.state, need.on_question, question.name, question.title, question.resolution";

const NEED_JOINS: &str = "need LEFT JOIN unit AS needed ON needed.id = need.on_unit LEFT JOIN question ON question.id = need.on_question";

impl Tracker<'_> {
    pub fn need(&mut self, id: UnitId, on: &On) -> Result<Vec<Need>, Error> {
        let change = self.begin()?;
        insert_need(change.sql(), id, on)?;
        change.commit()?;
        tracing::info!(name: "need.added", unit = id.0, on = %on, "need.added");
        self.needs(id)
    }

    pub fn unneed(&mut self, id: UnitId, on: &On) -> Result<Vec<Need>, Error> {
        let change = self.begin()?;
        load(change.sql(), id)?;
        let removed = match on {
            On::Unit(needed) => change.sql().execute(
                "DELETE FROM need WHERE unit = ?1 AND on_unit = ?2",
                params![id.0, needed.0],
            )?,
            On::Question(question) => match question_id(change.sql(), question)? {
                Some(question) => change.sql().execute(
                    "DELETE FROM need WHERE unit = ?1 AND on_question = ?2",
                    params![id.0, question.0],
                )?,
                None => 0,
            },
        };
        if removed == 0 {
            return Err(Error::NoSuchNeed { id, on: on.clone() });
        }
        change.commit()?;
        tracing::info!(name: "need.removed", unit = id.0, on = %on, "need.removed");
        self.needs(id)
    }

    pub fn needs(&self, id: UnitId) -> Result<Vec<Need>, Error> {
        let conn = self.store.sql();
        load(conn, id)?;
        read_needs(
            conn,
            &format!(
                "SELECT {NEED_COLUMNS} FROM {NEED_JOINS} WHERE need.unit = ?1 ORDER BY need.id"
            ),
            params![id.0],
        )
    }

    pub fn all_needs(&self) -> Result<Vec<Need>, Error> {
        read_needs(
            self.store.sql(),
            &format!("SELECT {NEED_COLUMNS} FROM {NEED_JOINS} ORDER BY need.unit, need.id"),
            [],
        )
    }

    pub fn on_its_way(&self) -> Result<u32, Error> {
        let count: i64 = self.store.sql().query_row(
            &format!(
                "SELECT count(*) FROM unit WHERE (({CLAIMABLE}) OR {IN_FLIGHT}) AND NOT {WAITING_ON_BROKEN_BASE}"
            ),
            [],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}

pub(crate) const CLAIMABLE: &str = "state = 'queued' AND id NOT IN (SELECT unit FROM unmet_need)";

pub(crate) const IN_FLIGHT: &str = "state IN ('claimed', 'ready_to_land', 'landing', 'recalling')";

pub(crate) const WAITING_ON_BROKEN_BASE: &str = "(state = 'ready_to_land' AND candidate IN (SELECT id FROM candidate WHERE broken_base IS NOT NULL))";

pub(crate) fn insert_need(conn: &Connection, id: UnitId, on: &On) -> Result<(), Error> {
    let unit = load(conn, id)?;
    let (column, target) = match on {
        On::Unit(needed) => {
            if *needed == id {
                return Err(Error::NeedsItself {
                    id,
                    title: unit.title,
                });
            }
            let needed_unit = load(conn, *needed)?;
            if reaches(conn, *needed, id)? {
                return Err(Error::NeedCycle {
                    id,
                    title: unit.title,
                    on: *needed,
                    on_title: needed_unit.title,
                });
            }
            ("on_unit", needed.0)
        }
        On::Question(question) => {
            let found = question_id(conn, question)?
                .ok_or_else(|| Error::NoSuchQuestion(question.clone()))?;
            ("on_question", found.0)
        }
    };
    let already = conn
        .query_row(
            &format!("SELECT 1 FROM need WHERE unit = ?1 AND {column} = ?2"),
            params![id.0, target],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if already {
        return Err(Error::AlreadyNeeds { id, on: on.clone() });
    }
    conn.execute(
        &format!("INSERT INTO need (unit, {column}) VALUES (?1, ?2)"),
        params![id.0, target],
    )?;
    Ok(())
}

fn reaches(conn: &Connection, from: UnitId, to: UnitId) -> Result<bool, Error> {
    Ok(conn
        .query_row(
            "WITH RECURSIVE reach(id) AS (
               SELECT ?1
               UNION
               SELECT need.on_unit FROM need JOIN reach ON need.unit = reach.id
               WHERE need.on_unit IS NOT NULL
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
    unit: i64,
    on_unit: Option<i64>,
    unit_title: Option<String>,
    unit_state: Option<String>,
    on_question: Option<i64>,
    question_name: Option<String>,
    question_title: Option<String>,
    resolution: Option<String>,
}

impl NeedRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<NeedRow> {
        Ok(NeedRow {
            unit: row.get(0)?,
            on_unit: row.get(1)?,
            unit_title: row.get(2)?,
            unit_state: row.get(3)?,
            on_question: row.get(4)?,
            question_name: row.get(5)?,
            question_title: row.get(6)?,
            resolution: row.get(7)?,
        })
    }

    fn into_need(self) -> Result<Need, Error> {
        let unit = UnitId(self.unit);
        let on = match (self.on_unit, self.unit_title, self.unit_state) {
            (Some(on), Some(title), Some(state)) => Needed::Unit {
                id: UnitId(on),
                title,
                state: parse(UnitId(on), "state", &state)?,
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
            unit,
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
