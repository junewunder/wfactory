use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use crate::clock::wall_micros;
use crate::{Error, OPEN_RETRIED_FOR, schema};

const TRANSITION: &str = "transition";
const COMPARED: &str = "log.compared";
const ROW: &str = "row";
const SAVED_AT: &str = "saved_at";
const ADDED_LATER: &str = "added_later";
const UNKNOWN_INVOCATION: &str = "unknown";
const EVENTS_READ_AGAIN: i64 = 1000;
const READS_ITS_CLOCK_BEFORE_ITS_LOG_BEGINS_BY_AT_MOST: Duration =
    OPEN_RETRIED_FOR.saturating_mul(2);

pub fn add_left_out(
    log: &Path,
    state: &Connection,
    after_row: i64,
    saved_before: Timestamp,
    as_logged: fn(Value) -> Value,
) -> Result<usize, Error> {
    let mut log = schema::writer(log, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    schema::refuse_a_log_of_another_version(&log)?;
    if Compared::now(&log, state, after_row, saved_before)?.changes_nothing() {
        return Ok(0);
    }
    let tx = log.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema::refuse_a_log_of_another_version(&tx)?;
    let compared = Compared::now(&tx, state, after_row, saved_before)?;
    for saved in &compared.left_out {
        add(&tx, saved, as_logged)?;
    }
    if let Some(up_to) = compared.nothing_missing_up_to {
        up_to.log_as_compared(&tx)?;
    }
    tx.commit()?;
    Ok(compared.left_out.len())
}

pub(crate) fn is_already_added(
    log: &Connection,
    name: &str,
    fields: &Map<String, Value>,
) -> Result<bool, Error> {
    let number = |field| fields.get(field).and_then(Value::as_i64);
    let (TRANSITION, Some(row), Some(saved_at)) = (name, number(ROW), number(SAVED_AT)) else {
        return Ok(false);
    };
    Ok(log
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM event
             WHERE name = 'transition' AND at = ?1
               AND json_extract(fields, '$.row') = ?2 AND json_extract(fields, '$.added_later'))",
        )?
        .query_row([in_micros(saved_at), row], |row| row.get(0))?)
}

fn in_micros(millis: i64) -> i64 {
    millis.saturating_mul(1000)
}

fn last_event(log: &Connection) -> Result<i64, Error> {
    Ok(
        log.query_row("SELECT coalesce(max(id), 0) FROM event", [], |row| {
            row.get(0)
        })?,
    )
}

fn began_at(log: &Connection) -> Result<Option<i64>, Error> {
    Ok(log
        .query_row(
            "SELECT opened_at FROM span ORDER BY id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Mark {
    row: i64,
    saved_at: i64,
}

impl Mark {
    fn read(row: &Row<'_>) -> rusqlite::Result<Mark> {
        Ok(Mark {
            row: row.get(0)?,
            saved_at: row.get(1)?,
        })
    }

    fn is_in(self, state: &Connection) -> Result<bool, Error> {
        Ok(state.query_row(
            "SELECT EXISTS (SELECT 1 FROM transition WHERE id = ?1 AND at = ?2)",
            [self.row, self.saved_at],
            |row| row.get(0),
        )?)
    }

    fn log_as_compared(self, log: &Connection) -> Result<(), Error> {
        log.execute(
            "INSERT INTO event (at, level, target, name, span, invocation, fields)
             VALUES (?1, 'DEBUG', 'logdb', ?2, NULL, ?3, ?4)",
            params![
                wall_micros(),
                COMPARED,
                UNKNOWN_INVOCATION,
                json!({ROW: self.row, SAVED_AT: self.saved_at}).to_string()
            ],
        )?;
        Ok(())
    }
}

struct Start {
    after_row: i64,
    after_event: i64,
    saved_since: i64,
}

impl Start {
    fn of(log: &Connection, state: &Connection, after_row: i64) -> Result<Start, Error> {
        let last_compared = log
            .query_row(
                "SELECT json_extract(fields, '$.row'), json_extract(fields, '$.saved_at'), id
                 FROM event WHERE id = (SELECT max(id) FROM event WHERE name = ?1)",
                [COMPARED],
                |row| Ok((Mark::read(row)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((compared, after_event)) = last_compared
            && compared.is_in(state)?
        {
            return Ok(Start {
                after_row: compared.row,
                after_event,
                saved_since: i64::MIN,
            });
        }
        let earlier = i64::try_from(READS_ITS_CLOCK_BEFORE_ITS_LOG_BEGINS_BY_AT_MOST.as_millis())
            .unwrap_or(i64::MAX);
        Ok(Start {
            after_row,
            after_event: 0,
            saved_since: began_at(log)?
                .map_or(i64::MIN, |began| (began / 1000).saturating_sub(earlier)),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Move {
    machine: String,
    subject: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
}

struct Saved {
    mark: Mark,
    moved: Move,
    note: String,
    detail: String,
}

impl Saved {
    fn read(row: &Row<'_>) -> rusqlite::Result<Saved> {
        Ok(Saved {
            mark: Mark::read(row)?,
            moved: Move::read(row)?,
            note: row.get(8)?,
            detail: row.get(9)?,
        })
    }
}

impl Move {
    fn read(row: &Row<'_>) -> rusqlite::Result<Move> {
        Ok(Move {
            machine: row.get(2)?,
            subject: row.get(3)?,
            from: row.get(4)?,
            event: row.get(5)?,
            to: row.get(6)?,
            actor: row.get(7)?,
        })
    }
}

struct LineWithNoRow {
    at: i64,
    moved: Move,
}

impl LineWithNoRow {
    fn may_tell_of(&self, saved: &Saved) -> bool {
        in_micros(saved.mark.saved_at) <= self.at && saved.moved == self.moved
    }
}

#[derive(Default)]
struct Logged {
    marks: HashSet<Mark>,
    by_a_build_that_logged_no_row: Vec<LineWithNoRow>,
}

impl Logged {
    fn after(log: &Connection, last_event: i64) -> Result<Logged, Error> {
        let of_these = if last_event == 0 {
            "name = 'transition' AND +id > ?1"
        } else {
            "+name = 'transition' AND id > ?1"
        };
        let mut logged = Logged::default();
        let mut lines = log.prepare(&format!(
            "SELECT json_extract(fields, '$.row'), json_extract(fields, '$.saved_at'),
                    json_extract(fields, '$.machine'), json_extract(fields, '$.id'),
                    json_extract(fields, '$.from'), json_extract(fields, '$.event'),
                    json_extract(fields, '$.to'), json_extract(fields, '$.actor'), at
             FROM event WHERE {of_these} ORDER BY id"
        ))?;
        let mut lines = lines.query([last_event])?;
        while let Some(line) = lines.next()? {
            if let Ok(mark) = Mark::read(line) {
                logged.marks.insert(mark);
            } else if let Ok(moved) = Move::read(line) {
                logged.by_a_build_that_logged_no_row.push(LineWithNoRow {
                    at: line.get(8)?,
                    moved,
                });
            }
        }
        Ok(logged)
    }

    fn lacks(&self, mut saved: Vec<Saved>) -> Vec<Saved> {
        saved.retain(|saved| !self.marks.contains(&saved.mark));
        for line in &self.by_a_build_that_logged_no_row {
            if let Some(told) = saved.iter().rposition(|saved| line.may_tell_of(saved)) {
                saved.remove(told);
            }
        }
        saved
    }
}

struct Compared {
    left_out: Vec<Saved>,
    nothing_missing_up_to: Option<Mark>,
}

impl Compared {
    const NOTHING_NEW: Compared = Compared {
        left_out: Vec::new(),
        nothing_missing_up_to: None,
    };

    fn now(
        log: &Connection,
        state: &Connection,
        after_row: i64,
        saved_before: Timestamp,
    ) -> Result<Compared, Error> {
        let last_saved = state
            .query_row(
                "SELECT id, at FROM transition ORDER BY id DESC LIMIT 1",
                [],
                Mark::read,
            )
            .optional()?;
        let start = Start::of(log, state, after_row)?;
        let Some(last_saved) = last_saved.filter(|last| last.row > start.after_row) else {
            return Ok(Compared::NOTHING_NEW);
        };
        let saved = state
            .prepare(
                "SELECT id, at, machine, subject, from_state, event, to_state, actor, note, detail
                 FROM transition WHERE id > ?1 AND id <= ?2 AND at >= ?3 ORDER BY id",
            )?
            .query_map(
                [start.after_row, last_saved.row, start.saved_since],
                Saved::read,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let (left_out, may_still_be_logged): (Vec<Saved>, Vec<Saved>) =
            Logged::after(log, start.after_event)?
                .lacks(saved)
                .into_iter()
                .partition(|saved| saved.mark.saved_at < saved_before.as_millisecond());
        let saves_reading = last_event(log)? - start.after_event >= EVENTS_READ_AGAIN;
        let moves_on = may_still_be_logged.is_empty() && (saves_reading || !left_out.is_empty());
        Ok(Compared {
            left_out,
            nothing_missing_up_to: moves_on.then_some(last_saved),
        })
    }

    fn changes_nothing(&self) -> bool {
        self.left_out.is_empty() && self.nothing_missing_up_to.is_none()
    }
}

fn add(log: &Connection, saved: &Saved, as_logged: fn(Value) -> Value) -> Result<(), Error> {
    let Saved {
        mark,
        moved,
        note,
        detail,
    } = saved;
    let detail = serde_json::from_str(detail)
        .map_or_else(|_| detail.clone(), |detail| as_logged(detail).to_string());
    let fields = json!({
        "machine": moved.machine,
        "id": moved.subject,
        "from": moved.from,
        "event": moved.event,
        "to": moved.to,
        "actor": moved.actor,
        "note": note,
        "detail": detail,
        ROW: mark.row,
        SAVED_AT: mark.saved_at,
        ADDED_LATER: true,
    });
    log.execute(
        "INSERT INTO event (at, level, target, name, span, invocation, fields)
         VALUES (?1, 'INFO', 'store', ?2, NULL, ?3, ?4)",
        params![
            in_micros(mark.saved_at),
            TRANSITION,
            UNKNOWN_INVOCATION,
            fields.to_string()
        ],
    )?;
    Ok(())
}
