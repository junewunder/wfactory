use std::collections::HashSet;
use std::path::Path;

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use crate::{Error, schema};

const TRANSITION: &str = "transition";
const ROW: &str = "row";
const SAVED_AT: &str = "saved_at";
const ADDED_LATER: &str = "added_later";
const INVOCATION_OF_A_KILLED_PROCESS: &str = "unknown";
const EVENTS_READ_AGAIN: i64 = 1000;

pub fn add_left_out(
    log: &Path,
    state: &Connection,
    saved_before: Timestamp,
    as_logged: fn(Value) -> Value,
) -> Result<usize, Error> {
    let mut log = schema::writer(log, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    if Compared::now(&log, state, saved_before)?.changes_nothing() {
        return Ok(0);
    }
    let tx = log.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let compared = Compared::now(&tx, state, saved_before)?;
    for saved in &compared.left_out {
        add(&tx, saved, as_logged)?;
    }
    if let Some(up_to) = compared.nothing_missing_up_to {
        tx.execute(
            "INSERT OR REPLACE INTO state_compared (id, row, saved_at, last_event) VALUES (1, ?1, ?2, ?3)",
            params![up_to.row, up_to.saved_at, last_event(&tx)?],
        )?;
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

pub(crate) fn forget_the_ids_of_removed_events(log: &Connection) -> Result<(), Error> {
    log.execute(
        "UPDATE state_compared SET last_event = min(last_event, ?1)",
        [last_event(log)?],
    )?;
    Ok(())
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Mark {
    row: i64,
    saved_at: i64,
}

impl Mark {
    const BEFORE_THE_FIRST: Mark = Mark {
        row: 0,
        saved_at: 0,
    };

    fn read(row: &Row<'_>) -> rusqlite::Result<Mark> {
        Ok(Mark {
            row: row.get(0)?,
            saved_at: row.get(1)?,
        })
    }

    fn is_in(self, state: &Connection) -> Result<bool, Error> {
        Ok(self == Mark::BEFORE_THE_FIRST
            || state.query_row(
                "SELECT EXISTS (SELECT 1 FROM transition WHERE id = ?1 AND at = ?2)",
                [self.row, self.saved_at],
                |row| row.get(0),
            )?)
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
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

#[derive(Default)]
struct Logged {
    marks: HashSet<Mark>,
    by_a_build_that_logged_no_row: HashSet<Move>,
}

impl Logged {
    fn after(log: &Connection, last_event: i64) -> Result<Logged, Error> {
        let mut logged = Logged::default();
        let mut lines = log.prepare(
            "SELECT json_extract(fields, '$.row'), json_extract(fields, '$.saved_at'),
                    json_extract(fields, '$.machine'), json_extract(fields, '$.id'),
                    json_extract(fields, '$.from'), json_extract(fields, '$.event'),
                    json_extract(fields, '$.to'), json_extract(fields, '$.actor')
             FROM event WHERE id > ?1 AND +name = 'transition'",
        )?;
        let mut lines = lines.query([last_event])?;
        while let Some(line) = lines.next()? {
            if let Ok(mark) = Mark::read(line) {
                logged.marks.insert(mark);
            } else if let Ok(moved) = Move::read(line) {
                logged.by_a_build_that_logged_no_row.insert(moved);
            }
        }
        Ok(logged)
    }

    fn has(&self, saved: &Saved) -> bool {
        self.marks.contains(&saved.mark)
            || self.by_a_build_that_logged_no_row.contains(&saved.moved)
    }
}

struct Compared {
    left_out: Vec<Saved>,
    nothing_missing_up_to: Option<Mark>,
}

impl Compared {
    fn now(
        log: &Connection,
        state: &Connection,
        saved_before: Timestamp,
    ) -> Result<Compared, Error> {
        let last_saved = state
            .query_row(
                "SELECT id, at FROM transition ORDER BY id DESC LIMIT 1",
                [],
                Mark::read,
            )
            .optional()?
            .unwrap_or(Mark::BEFORE_THE_FIRST);
        let before = log
            .query_row(
                "SELECT row, saved_at, last_event FROM state_compared",
                [],
                |row| Ok((Mark::read(row)?, row.get::<_, i64>(2)?)),
            )
            .optional()?;
        let Some((up_to, last_read)) = before else {
            return Ok(Compared::from_here_on(last_saved));
        };
        if !up_to.is_in(state)? {
            return Ok(Compared::from_here_on(last_saved));
        }
        if up_to == last_saved {
            return Ok(Compared {
                left_out: Vec::new(),
                nothing_missing_up_to: None,
            });
        }
        let logged = Logged::after(log, last_read)?;
        let (left_out, may_still_be_logged): (Vec<Saved>, Vec<Saved>) = state
            .prepare(
                "SELECT id, at, machine, subject, from_state, event, to_state, actor, note, detail
                 FROM transition WHERE id > ?1 AND id <= ?2 ORDER BY id",
            )?
            .query_map([up_to.row, last_saved.row], Saved::read)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|saved| !logged.has(saved))
            .partition(|saved| saved.mark.saved_at < saved_before.as_millisecond());
        let saves_reading = last_event(log)? - last_read >= EVENTS_READ_AGAIN;
        let moves_on = may_still_be_logged.is_empty() && (saves_reading || !left_out.is_empty());
        Ok(Compared {
            left_out,
            nothing_missing_up_to: moves_on.then_some(last_saved),
        })
    }

    fn from_here_on(last_saved: Mark) -> Compared {
        Compared {
            left_out: Vec::new(),
            nothing_missing_up_to: Some(last_saved),
        }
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
            INVOCATION_OF_A_KILLED_PROCESS,
            fields.to_string()
        ],
    )?;
    Ok(())
}
