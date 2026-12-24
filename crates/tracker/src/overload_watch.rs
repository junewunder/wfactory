use jiff::{SignedDuration, Timestamp};
use machines::overload_watch::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use store::Store;

use crate::{Error, KEEPER_ACTOR, RunId};

pub const LOAD_READ_EVERY: SignedDuration = SignedDuration::from_mins(1);
pub const LOAD_READINGS_KEPT: SignedDuration = SignedDuration::from_mins(65);
pub const LOAD_SHOWN_OVER: SignedDuration = SignedDuration::from_hours(1);
const READINGS_KEY: &str = "load_readings";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "machine", rename_all = "snake_case")]
pub enum Load {
    Known {
        threads: usize,
        load: f64,
        cpu_used_ms: Option<u64>,
    },
    Unknown {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadReading {
    pub at: Timestamp,
    #[serde(flatten)]
    pub load: Load,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overload {
    pub since: Timestamp,
    pub says: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LoadOver {
    pub threads: usize,
    pub average: f64,
    pub highest: f64,
    pub readings: u32,
}

pub fn load_over(readings: &[LoadReading], now: Timestamp) -> Option<LoadOver> {
    let mut over: Option<LoadOver> = None;
    let mut sum = 0.0;
    for reading in readings {
        let Load::Known { threads, load, .. } = reading.load else {
            continue;
        };
        if reading.at > now || now.duration_since(reading.at) > LOAD_SHOWN_OVER {
            continue;
        }
        sum += load;
        let (readings, highest) = over.map_or((1, load), |over| {
            (over.readings + 1, over.highest.max(load))
        });
        over = Some(LoadOver {
            threads,
            average: sum / f64::from(readings),
            highest,
            readings,
        });
    }
    over
}

fn key(run: RunId) -> String {
    format!("overloaded/{run}")
}

fn kept<T: DeserializeOwned>(conn: &Connection, key: &str) -> Result<Option<T>, Error> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(saved
        .map(|saved| serde_json::from_str(&saved))
        .transpose()?)
}

fn keep<T: Serialize>(conn: &Connection, key: &str, value: &T) -> Result<(), Error> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

pub fn load_readings(conn: &Connection) -> Result<Vec<LoadReading>, Error> {
    Ok(kept(conn, READINGS_KEY)?.unwrap_or_default())
}

pub fn overload(conn: &Connection, run: RunId) -> Result<Option<Overload>, Error> {
    kept(conn, &key(run))
}

pub struct OverloadWatch<'store> {
    store: &'store mut Store,
}

impl<'store> OverloadWatch<'store> {
    pub fn new(store: &'store mut Store) -> OverloadWatch<'store> {
        OverloadWatch { store }
    }

    pub fn read(&mut self, reading: LoadReading) -> Result<Vec<LoadReading>, Error> {
        let change = self.store.change()?;
        let mut readings = load_readings(change.sql())?;
        readings.retain(|earlier| {
            earlier.at < reading.at && reading.at.duration_since(earlier.at) <= LOAD_READINGS_KEPT
        });
        readings.push(reading);
        keep(change.sql(), READINGS_KEY, &readings)?;
        change.commit()?;
        Ok(readings)
    }

    pub fn overload(
        &mut self,
        run: RunId,
        overload: &Overload,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        if self::overload(change.sql(), run)?.is_some() {
            return Ok(false);
        }
        change.transition(
            run.0,
            State::KeepsUp,
            Event::Overload,
            KEEPER_ACTOR,
            &overload.says,
            serde_json::json!({ "since": overload.since }),
            now,
        )?;
        keep(change.sql(), &key(run), overload)?;
        change.commit()?;
        Ok(true)
    }

    pub fn ease(&mut self, run: RunId, why: &str, now: Timestamp) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let Some(overload) = self::overload(change.sql(), run)? else {
            return Ok(false);
        };
        change.transition(
            run.0,
            State::Overloaded,
            Event::Ease,
            KEEPER_ACTOR,
            why,
            serde_json::json!({ "since": overload.since }),
            now,
        )?;
        change
            .sql()
            .execute("DELETE FROM meta WHERE key = ?1", params![key(run)])?;
        change.commit()?;
        Ok(true)
    }
}
