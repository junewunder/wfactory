use std::collections::BTreeSet;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};

use crate::probes::ProbeColumns;
use crate::questions::question_id;
use crate::waits::{moving_without_the_owner, path_between};
use crate::{Error, Need, Needed, On, QuestionId, Resolved, Tracker, UnitId, load, parse};

const NEED_COLUMNS: &str = "need.unit, need.on_unit, needed.title, needed.state, need.on_question, question.name, question.title, question.resolution, need.on_probe, probe.name, probe.arg, probe.checked_at, probe.error, probe.met_at, probe.detail, probe.why, need.after, CASE WHEN question.asked_you = 0 AND question.resolved_at IS NULL THEN question.recipient END";

const NEED_JOINS: &str = "need LEFT JOIN unit AS needed ON needed.id = need.on_unit LEFT JOIN question ON question.id = need.on_question LEFT JOIN probe ON probe.id = need.on_probe";

impl Tracker<'_> {
    pub fn need(&mut self, id: UnitId, on: &On, now: Timestamp) -> Result<Vec<Need>, Error> {
        let change = self.begin()?;
        insert_need(change.sql(), id, on)?;
        change.commit()?;
        tracing::info!(name: "need.added", unit = id.0, on = %on, "need.added");
        self.needs(id, now)
    }

    pub fn unneed(&mut self, id: UnitId, on: &On, now: Timestamp) -> Result<Vec<Need>, Error> {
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
            On::Probe { name, arg } => change.sql().execute(
                "DELETE FROM need WHERE unit = ?1 AND on_probe = (SELECT id FROM probe WHERE name = ?2 AND arg = ?3)",
                params![id.0, name, arg],
            )?,
            On::Time(at) => change.sql().execute(
                "DELETE FROM need WHERE unit = ?1 AND after = ?2",
                params![id.0, at.as_millisecond()],
            )?,
            On::Job(_) => 0,
        };
        if removed == 0 {
            return Err(Error::NoSuchNeed { id, on: on.clone() });
        }
        change.commit()?;
        tracing::info!(name: "need.removed", unit = id.0, on = %on, "need.removed");
        self.needs(id, now)
    }

    pub fn needs(&self, id: UnitId, now: Timestamp) -> Result<Vec<Need>, Error> {
        needs_of(self.store.sql()?, id, now)
    }

    pub fn all_needs(&self, now: Timestamp) -> Result<Vec<Need>, Error> {
        read_needs(
            self.store.sql()?,
            &format!("SELECT {NEED_COLUMNS} FROM {NEED_JOINS} ORDER BY need.unit, need.id"),
            [],
            now,
        )
    }

    pub fn needed_by(&self, id: UnitId) -> Result<BTreeSet<UnitId>, Error> {
        needed_by(self.store.sql()?, id)
    }

    pub fn on_its_way(&self, now: Timestamp) -> Result<u32, Error> {
        Ok(u32::try_from(self.moving(now)?.len()).unwrap_or(u32::MAX))
    }

    pub fn moving(&self, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
        moving_without_the_owner(self.store.sql()?, now)
    }

    pub fn claimable(&self, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
        Ok(self
            .store
            .sql()?
            .prepare_cached(&format!("SELECT id FROM unit WHERE {CLAIMABLE}"))?
            .query_map(named_params! {":now": now.as_millisecond()}, |row| {
                row.get(0).map(UnitId)
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn draft_being_closed(&self, id: UnitId) -> Result<Option<String>, Error> {
        draft_being_closed(self.store.sql()?, id)
    }

    pub fn queued_and_started_before(&self, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
        Ok(self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT id FROM unit WHERE attempt > 0 AND {CLAIMABLE}"
            ))?
            .query_map(named_params! {":now": now.as_millisecond()}, |row| {
                row.get(0).map(UnitId)
            })?
            .collect::<Result<_, _>>()?)
    }
}

pub(crate) fn draft_being_closed(conn: &Connection, id: UnitId) -> Result<Option<String>, Error> {
    Ok(conn
        .prepare_cached("SELECT url FROM draft_close WHERE unit = ?1")?
        .query_row(params![id.0], |row| row.get(0))
        .optional()?)
}

macro_rules! needs_met {
    () => {
        "state = 'queued' AND id NOT IN (SELECT unit FROM unmet_need) AND id NOT IN (SELECT unit FROM need WHERE after > :now) AND id NOT IN (SELECT unit FROM draft_close)"
    };
}

macro_rules! open_to_lanes {
    () => {
        "(unit.key IS NULL OR unit.key NOT IN (SELECT json_extract(wish.detail, '$.key') FROM transition AS wish
           WHERE wish.id IN (SELECT max(id) FROM transition WHERE machine = 'wish' GROUP BY subject)
             AND wish.to_state = 'kept_for_its_session'))"
    };
}

macro_rules! left_running {
    () => {
        "EXISTS (SELECT 1 FROM job WHERE job.state IN ('launching', 'running', 'stopping') AND job.tag LIKE 't' || unit.id || '.a' || unit.attempt || '.%')"
    };
}

pub(crate) const OPEN_TO_LANES: &str = open_to_lanes!();

pub(crate) const NEEDS_MET: &str = concat!(needs_met!(), " AND ", open_to_lanes!());

pub(crate) const LEFT_RUNNING: &str = left_running!();

pub(crate) const CLAIMABLE_BY_NAME: &str = concat!(needs_met!(), " AND NOT ", left_running!());

pub(crate) const CLAIMABLE: &str = concat!(
    needs_met!(),
    " AND NOT ",
    left_running!(),
    " AND ",
    open_to_lanes!()
);

pub(crate) const TAKES_ITS_DEFAULT: &str = "SELECT id FROM question WHERE resolved_at IS NULL AND default_after_ms IS NOT NULL AND EXISTS (SELECT 1 FROM run WHERE ended_at IS NULL)";

pub(crate) const IN_FLIGHT: &str = "state IN ('claimed', 'parking', 'dropping', 'requeueing', 'ready_to_land', 'landing', 'recalling')";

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
            if path_between(conn, *needed, id)?.is_some() {
                return Err(Error::NeedCycle {
                    id,
                    title: unit.title,
                    on: *needed,
                    on_title: needed_unit.title,
                });
            }
            ("on_unit", needed.0)
        }
        On::Job(_) => {
            return Err(Error::NeedOnJob {
                id,
                title: unit.title,
                on: on.clone(),
            });
        }
        On::Question(question) => {
            let found = question_id(conn, question)?
                .ok_or_else(|| Error::NoSuchQuestion(question.clone()))?;
            ("on_question", found.0)
        }
        On::Probe { name, arg } => ("on_probe", crate::probes::probe_row(conn, name, arg)?),
        On::Time(at) => ("after", at.as_millisecond()),
    };
    let already = conn
        .prepare_cached(&format!(
            "SELECT 1 FROM need WHERE unit = ?1 AND {column} = ?2"
        ))?
        .query_row(params![id.0, target], |_| Ok(()))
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

pub(crate) fn needs_of(conn: &Connection, id: UnitId, now: Timestamp) -> Result<Vec<Need>, Error> {
    load(conn, id)?;
    read_needs(
        conn,
        &format!("SELECT {NEED_COLUMNS} FROM {NEED_JOINS} WHERE need.unit = ?1 ORDER BY need.id"),
        params![id.0],
        now,
    )
}

pub(crate) fn needed_by(conn: &Connection, id: UnitId) -> Result<BTreeSet<UnitId>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT need.unit FROM need JOIN unit ON unit.id = need.unit
             WHERE need.on_unit = ?1 AND unit.state NOT IN ('done', 'dropped')",
        )?
        .query_map(params![id.0], |row| row.get(0).map(UnitId))?
        .collect::<Result<_, _>>()?)
}

fn read_needs(
    conn: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
    now: Timestamp,
) -> Result<Vec<Need>, Error> {
    let rows: Vec<NeedRow> = conn
        .prepare_cached(sql)?
        .query_map(args, NeedRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter().map(|row| row.into_need(now)).collect()
}

struct NeedRow {
    unit: i64,
    on_unit: Option<i64>,
    unit_title: Option<String>,
    unit_state: Option<String>,
    on_question: Option<i64>,
    question_name: Option<String>,
    question_title: Option<String>,
    asked_of_other: Option<String>,
    resolution: Option<String>,
    on_probe: Option<i64>,
    probe: ProbeColumns,
    after: Option<i64>,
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
            on_probe: row.get(8)?,
            probe: ProbeColumns::read(row, 9)?,
            after: row.get(16)?,
            asked_of_other: row.get(17)?,
        })
    }

    fn into_need(self, now: Timestamp) -> Result<Need, Error> {
        let unit = UnitId(self.unit);
        let on = match (self.on_unit, self.unit_title, self.unit_state) {
            (Some(on), Some(title), Some(state)) => Needed::Unit {
                id: UnitId(on),
                title,
                state: parse(UnitId(on), "state", &state)?,
            },
            _ if self.on_probe.is_some() => {
                let (name, arg, probed) = self.probe.into_probed()?;
                Needed::Probe { name, arg, probed }
            }
            _ if self.after.is_some() => {
                let after = self.after.unwrap_or_default();
                let at = Timestamp::from_millisecond(after).map_err(|_| Error::Corrupt {
                    id: unit,
                    column: "need.after",
                    value: after.to_string(),
                })?;
                Needed::Time {
                    at,
                    passed: now >= at,
                }
            }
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
                    asked_of_other: self.asked_of_other,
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
        "defaulted" => Ok(Resolved::Defaulted),
        other => Err(Error::CorruptQuestion {
            id,
            column: "resolution",
            value: other.to_owned(),
        }),
    }
}
