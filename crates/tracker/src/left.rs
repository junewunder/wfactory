use std::fmt::Display;

use jiff::Timestamp;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::needs::{LEFT_RUNNING, needs_of};
use crate::waits::last_note;
use crate::{Error, Run, RunId, UnitId, load};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LeftWaiting {
    unit: UnitId,
    title: String,
    on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LeftForTheOwner {
    unit: UnitId,
    title: String,
    stands: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Left {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    for_the_owner: Vec<LeftForTheOwner>,
    waiting: Vec<LeftWaiting>,
    ready_to_land: u32,
    stuck: u32,
    queued: u32,
}

impl Left {
    pub(crate) fn had_work(&self) -> bool {
        !self.waiting.is_empty() || self.ready_to_land + self.stuck + self.queued > 0
    }
}

impl Display for LeftWaiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} (unit {}) waits on ", self.title, self.unit)?;
        if self.on.is_empty() {
            f.write_str("something this wf build could not read")
        } else {
            f.write_str(&self.on.join(" and "))
        }
    }
}

impl Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "It left {} ready to land, {} stuck, {} queued and {} waiting",
            self.ready_to_land,
            self.stuck,
            self.queued,
            self.waiting.len()
        )?;
        for (n, waiting) in self.waiting.iter().enumerate() {
            write!(f, "{} {waiting}", if n == 0 { ":" } else { ";" })?;
        }
        for (n, left) in self.for_the_owner.iter().enumerate() {
            let before = if n == 0 {
                ". Not waiting, but left for you:"
            } else {
                ";"
            };
            write!(
                f,
                "{before} {:?} (unit {}) {}",
                left.title, left.unit, left.stands
            )?;
        }
        Ok(())
    }
}

fn key(run: RunId) -> String {
    format!("run_left/{run}")
}

fn count(conn: &Connection, states: &[State]) -> Result<u32, Error> {
    let mut total = 0;
    for state in states {
        total += conn.query_row(
            "SELECT count(*) FROM unit WHERE state = ?1",
            params![state.to_string()],
            |row| row.get::<_, u32>(0),
        )?;
    }
    Ok(total)
}

fn waits_on(conn: &Connection, unit: UnitId, now: Timestamp) -> Vec<String> {
    match crate::waits::wait_of(conn, unit, now) {
        Ok(waiting) => waiting
            .iter()
            .flat_map(|waiting| &waiting.things)
            .map(crate::Standing::for_the_owner)
            .collect(),
        Err(error) => {
            tracing::warn!(name: "run.left_wait_unread", unit = unit.0, why = %error, "run.left_wait_unread");
            Vec::new()
        }
    }
}

fn first_line(note: &str) -> &str {
    note.lines().next().unwrap_or_default().trim()
}

fn why_queued(conn: &Connection, run: &Run, unit: UnitId, now: Timestamp) -> Result<String, Error> {
    let unmet: Vec<String> = needs_of(conn, unit, now)?
        .iter()
        .filter(|need| !need.met)
        .map(|need| need.on.to_string())
        .collect();
    if !unmet.is_empty() {
        return Ok(format!("is queued and needs {}", unmet.join(" and ")));
    }
    let draft: Option<String> = conn
        .query_row(
            "SELECT url FROM draft_close WHERE unit = ?1",
            params![unit.0],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(url) = draft {
        return Ok(format!(
            "is queued, and wf still closes the draft pull request of its earlier attempt, {url}"
        ));
    }
    let left_running: bool = conn.query_row(
        &format!("SELECT {LEFT_RUNNING} FROM unit WHERE id = ?1"),
        params![unit.0],
        |row| row.get(0),
    )?;
    Ok(String::from(if left_running {
        "is queued, and a job of its earlier attempt still runs"
    } else if run.takes(&load(conn, unit)?.labels) {
        "is queued, and no lane claimed it before the run ended"
    } else {
        "is queued, and no lane of the run takes it"
    }))
}

fn for_the_owner(
    conn: &Connection,
    run: &Run,
    now: Timestamp,
) -> Result<Vec<LeftForTheOwner>, Error> {
    let left: Vec<(i64, String, String)> = conn
        .prepare(
            "SELECT id, title, state FROM unit
             WHERE state IN ('stuck', 'parked', 'queued') ORDER BY id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    left.into_iter()
        .map(|(unit, title, state)| {
            let unit = UnitId(unit);
            let stands = if state == State::Queued.to_string() {
                why_queued(conn, run, unit, now)?
            } else {
                match first_line(&last_note(conn, unit)?) {
                    "" => format!("is {state}"),
                    why => format!("is {state}: {why}"),
                }
            };
            Ok(LeftForTheOwner {
                unit,
                title,
                stands,
            })
        })
        .collect()
}

fn left_at(conn: &Connection, run: &Run, now: Timestamp) -> Result<Left, Error> {
    let waiting: Vec<(i64, String)> = conn
        .prepare("SELECT id, title FROM unit WHERE state = ?1 ORDER BY id")?
        .query_map(params![State::Waiting.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(Left {
        for_the_owner: match run.out_of_work_at {
            Some(_) => for_the_owner(conn, run, now)?,
            None => Vec::new(),
        },
        waiting: waiting
            .into_iter()
            .map(|(unit, title)| LeftWaiting {
                unit: UnitId(unit),
                title,
                on: waits_on(conn, UnitId(unit), now),
            })
            .collect(),
        ready_to_land: count(conn, &[State::ReadyToLand, State::Landing])?,
        stuck: count(conn, &[State::Stuck])?,
        queued: count(conn, &[State::Queued])?,
    })
}

pub(crate) fn record(conn: &Connection, run: &Run, now: Timestamp) -> Result<(), Error> {
    let left = left_at(conn, run, now)?;
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
        params![key(run.id), serde_json::to_string(&left)?],
    )?;
    Ok(())
}

pub(crate) fn read(conn: &Connection, run: RunId) -> Result<Option<Left>, Error> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key(run)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(saved.as_deref().map(serde_json::from_str).transpose()?)
}
