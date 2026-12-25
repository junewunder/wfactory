use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use store::Store;

use crate::{Error, UnitId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitsOn {
    Room,
    Usage,
    Build,
}

impl WaitsOn {
    fn name(self) -> &'static str {
        match self {
            WaitsOn::Room => "room",
            WaitsOn::Usage => "usage",
            WaitsOn::Build => "build",
        }
    }

    fn parse(text: &str) -> Option<WaitsOn> {
        match text {
            "room" => Some(WaitsOn::Room),
            "usage" => Some(WaitsOn::Usage),
            "build" => Some(WaitsOn::Build),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct LaneWaitId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaneWait {
    pub id: LaneWaitId,
    pub holder: String,
    pub waits_on: WaitsOn,
    pub unit: Option<UnitId>,
    pub attempt: Option<u32>,
    pub memory: Option<u64>,
    pub slots: Vec<String>,
    pub until: Option<Timestamp>,
    pub why: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildWait {
    pub unit: UnitId,
    pub attempt: u32,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomWait {
    pub unit: UnitId,
    pub attempt: u32,
    pub memory: Option<u64>,
    pub slots: Vec<String>,
    pub why: String,
}

pub const LEFT_UNDER_LEVEL: &str = "% of the 5-hour window is left, under the ";
pub const USAGE_LIMIT_ENDED: &str = "the plan's usage limit ended its session";
pub const STILL_REFUSED: &str = "a try found that the plan still refuses sessions";
pub const PROGRAM_MISSING_ENDED: &str = "the worker's program could not be found or executed";

impl LaneWait {
    pub(crate) fn missing_program(&self) -> Option<&str> {
        self.why
            .find(PROGRAM_MISSING_ENDED)
            .and_then(|start| self.why.get(start..))
    }
}

pub(crate) fn paused_for_the_missing_program(
    conn: &Connection,
    missing: &str,
    upto: i64,
) -> Result<bool, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM lane_wait
         WHERE waits_on = 'usage' AND instr(why, ?1) > 0 AND started_at <= ?2)",
        )?
        .query_row(params![missing, upto], |row| row.get(0))?)
}

const COLUMNS: &str =
    "id, holder, waits_on, unit, attempt, memory, slots, until, why, started_at, ended_at";

fn time(column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptTime {
        table: "lane_wait",
        column,
        value: ms,
    })
}

type RawWait = (
    i64,
    String,
    String,
    Option<i64>,
    Option<u32>,
    Option<i64>,
    String,
    Option<i64>,
    String,
    i64,
    Option<i64>,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawWait> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
    ))
}

fn cooked(raw: RawWait) -> Result<LaneWait, Error> {
    let (id, holder, waits_on, unit, attempt, memory, slots, until, why, started_at, ended_at) =
        raw;
    let corrupt =
        |column: &'static str, value: String| Error::CorruptLaneWait { id, column, value };
    Ok(LaneWait {
        id: LaneWaitId(id),
        holder,
        waits_on: WaitsOn::parse(&waits_on).ok_or_else(|| corrupt("waits_on", waits_on.clone()))?,
        unit: unit.map(UnitId),
        attempt,
        memory: memory
            .map(|bytes| u64::try_from(bytes).map_err(|_| corrupt("memory", bytes.to_string())))
            .transpose()?,
        slots: serde_json::from_str(&slots).map_err(|_| corrupt("slots", slots.clone()))?,
        until: until.map(|ms| time("until", ms)).transpose()?,
        why,
        started_at: time("started_at", started_at)?,
        ended_at: ended_at.map(|ms| time("ended_at", ms)).transpose()?,
    })
}

pub fn open_lane_waits(conn: &Connection) -> Result<Vec<LaneWait>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM lane_wait WHERE ended_at IS NULL ORDER BY started_at, id"
    ))?
    .query_map([], raw)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(cooked)
    .collect()
}

pub fn lane_waits_during(
    conn: &Connection,
    unit: UnitId,
    from: Timestamp,
    until: Timestamp,
) -> Result<Vec<LaneWait>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM lane_wait
         WHERE (unit = ?1 OR unit IS NULL) AND started_at < ?3 AND (ended_at IS NULL OR ended_at > ?2)
         ORDER BY started_at, id"
    ))?
    .query_map(
        params![unit.0, from.as_millisecond(), until.as_millisecond()],
        raw,
    )?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(cooked)
    .collect()
}

pub fn waits_of_every_lane_during(
    conn: &Connection,
    from: Timestamp,
    until: Timestamp,
) -> Result<Vec<LaneWait>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM lane_wait
         WHERE started_at < ?2 AND (ended_at IS NULL OR ended_at > ?1)
         ORDER BY started_at, id"
    ))?
    .query_map(params![from.as_millisecond(), until.as_millisecond()], raw)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(cooked)
    .collect()
}

pub fn pauses_started(conn: &Connection, after: i64, upto: i64) -> Result<Vec<LaneWait>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM lane_wait WHERE waits_on = 'usage' AND started_at > ?1 AND started_at <= ?2
         ORDER BY started_at, id"
    ))?
    .query_map(params![after, upto], raw)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(cooked)
    .collect()
}

pub struct LaneWaits<'s> {
    store: &'s mut Store,
}

fn open_of(conn: &Connection, holder: &str, on: WaitsOn) -> Result<Option<LaneWait>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM lane_wait WHERE holder = ?1 AND waits_on = ?2 AND ended_at IS NULL"
    ))?
    .query_row(params![holder, on.name()], raw)
    .optional()?
    .map(cooked)
    .transpose()
}

fn end_in(conn: &Connection, wait: &LaneWait, at: Timestamp) -> Result<(), Error> {
    conn.execute(
        "UPDATE lane_wait SET ended_at = max(?2, started_at) WHERE id = ?1 AND ended_at IS NULL",
        params![wait.id.0, at.as_millisecond()],
    )?;
    Ok(())
}

fn log_ended(wait: &LaneWait, at: Timestamp) {
    match wait.waits_on {
        WaitsOn::Usage => tracing::info!(
            name: "lane.resumed_after_usage",
            holder = wait.holder,
            wait = wait.id.0,
            paused_ms = at.duration_since(wait.started_at).as_millis(),
            "lane.resumed_after_usage"
        ),
        WaitsOn::Build => tracing::info!(
            name: "lane.build_wait_ended",
            holder = wait.holder,
            wait = wait.id.0,
            unit = wait.unit.map(|unit| unit.0),
            attempt = wait.attempt,
            waited_ms = at.duration_since(wait.started_at).as_millis(),
            "lane.build_wait_ended"
        ),
        WaitsOn::Room => tracing::info!(
            name: "lane.room_wait_ended",
            holder = wait.holder,
            wait = wait.id.0,
            unit = wait.unit.map(|unit| unit.0),
            attempt = wait.attempt,
            waited_ms = at.duration_since(wait.started_at).as_millis(),
            "lane.room_wait_ended"
        ),
    }
}

pub(crate) fn level_named_in(why: &str) -> Option<&str> {
    why.split_once(LEFT_UNDER_LEVEL).map(|(_, level)| level)
}

impl<'s> LaneWaits<'s> {
    pub fn new(store: &'s mut Store) -> LaneWaits<'s> {
        LaneWaits { store }
    }

    pub fn waits_for_room(
        &mut self,
        holder: &str,
        wait: &RoomWait,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<LaneWaitId, Error> {
        let change = self.store.change()?;
        let at = stamp();
        let earlier = open_of(change.sql(), holder, WaitsOn::Room)?;
        if let Some(earlier) = &earlier {
            end_in(change.sql(), earlier, at)?;
        }
        change.sql().execute(
            "INSERT INTO lane_wait (holder, waits_on, unit, attempt, memory, slots, why, started_at)
             VALUES (?1, 'room', ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                holder,
                wait.unit.0,
                wait.attempt,
                wait.memory.map(|bytes| i64::try_from(bytes).unwrap_or(i64::MAX)),
                serde_json::json!(wait.slots).to_string(),
                wait.why,
                at.as_millisecond()
            ],
        )?;
        let id = LaneWaitId(change.sql().last_insert_rowid());
        change.commit()?;
        if let Some(earlier) = &earlier {
            log_ended(earlier, at);
        }
        tracing::info!(
            name: "lane.room_wait_started",
            holder,
            wait = id.0,
            unit = wait.unit.0,
            attempt = wait.attempt,
            memory = wait.memory,
            slots = wait.slots.join(","),
            why = wait.why,
            "lane.room_wait_started"
        );
        Ok(id)
    }

    pub fn waits_for_build(
        &mut self,
        holder: &str,
        wait: &BuildWait,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<LaneWaitId, Error> {
        let change = self.store.change()?;
        let at = stamp();
        let earlier = open_of(change.sql(), holder, WaitsOn::Build)?;
        if let Some(earlier) = &earlier {
            end_in(change.sql(), earlier, at)?;
        }
        change.sql().execute(
            "INSERT INTO lane_wait (holder, waits_on, unit, attempt, why, started_at)
             VALUES (?1, 'build', ?2, ?3, ?4, ?5)",
            params![
                holder,
                wait.unit.0,
                wait.attempt,
                wait.why,
                at.as_millisecond()
            ],
        )?;
        let id = LaneWaitId(change.sql().last_insert_rowid());
        change.commit()?;
        if let Some(earlier) = &earlier {
            log_ended(earlier, at);
        }
        tracing::info!(
            name: "lane.build_wait_started",
            holder,
            wait = id.0,
            unit = wait.unit.0,
            attempt = wait.attempt,
            why = wait.why,
            "lane.build_wait_started"
        );
        Ok(id)
    }

    pub fn still_waits_for_room(&mut self, id: LaneWaitId, wait: &RoomWait) -> Result<(), Error> {
        let change = self.store.change()?;
        change.sql().execute(
            "UPDATE lane_wait SET memory = ?2, slots = ?3, why = ?4
             WHERE id = ?1 AND ended_at IS NULL AND (memory IS NOT ?2 OR slots != ?3 OR why != ?4)",
            params![
                id.0,
                wait.memory
                    .map(|bytes| i64::try_from(bytes).unwrap_or(i64::MAX)),
                serde_json::json!(wait.slots).to_string(),
                wait.why
            ],
        )?;
        change.commit()?;
        Ok(())
    }

    pub fn paused_for_usage(
        &mut self,
        holder: &str,
        until: Timestamp,
        why: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<bool, Error> {
        let is_this_pause = |earlier: &LaneWait| {
            earlier.until == Some(until) && level_named_in(&earlier.why) == level_named_in(why)
        };
        if open_of(self.store.sql()?, holder, WaitsOn::Usage)?
            .as_ref()
            .is_some_and(is_this_pause)
        {
            return Ok(false);
        }
        let change = self.store.change()?;
        let earlier = open_of(change.sql(), holder, WaitsOn::Usage)?;
        if earlier.as_ref().is_some_and(is_this_pause) {
            return Ok(false);
        }
        let at = stamp();
        if let Some(earlier) = &earlier {
            end_in(change.sql(), earlier, at)?;
        }
        change.sql().execute(
            "INSERT INTO lane_wait (holder, waits_on, until, why, started_at)
             VALUES (?1, 'usage', ?2, ?3, ?4)",
            params![holder, until.as_millisecond(), why, at.as_millisecond()],
        )?;
        let id = change.sql().last_insert_rowid();
        change.commit()?;
        tracing::info!(
            name: "lane.paused_for_usage",
            holder,
            wait = id,
            until = %until,
            why,
            "lane.paused_for_usage"
        );
        Ok(true)
    }

    pub fn end(
        &mut self,
        holder: &str,
        on: WaitsOn,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<bool, Error> {
        if open_of(self.store.sql()?, holder, on)?.is_none() {
            return Ok(false);
        }
        let change = self.store.change()?;
        let Some(open) = open_of(change.sql(), holder, on)? else {
            return Ok(false);
        };
        let at = stamp();
        end_in(change.sql(), &open, at)?;
        change.commit()?;
        log_ended(&open, at);
        Ok(true)
    }

    pub fn end_all(&mut self, holder: &str, stamp: impl Fn() -> Timestamp) -> Result<(), Error> {
        for on in [WaitsOn::Room, WaitsOn::Usage, WaitsOn::Build] {
            self.end(holder, on, &stamp)?;
        }
        Ok(())
    }
}
