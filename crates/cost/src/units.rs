use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use tracker::UnitId;
use wf::UnitState;

use crate::figures::Figures;
use crate::sessions;

pub(crate) const LOG: &str = "log.db";
const STATE: &str = "state.db";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitCost {
    pub unit: UnitId,
    pub title: String,
    pub state: String,
    #[serde(flatten)]
    pub figures: Figures,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Group {
    pub units: Vec<UnitCost>,
    pub totals: Figures,
}

impl Group {
    fn push(&mut self, unit: UnitCost) {
        self.totals += unit.figures;
        self.units.push(unit);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Units {
    pub since: Option<Timestamp>,
    pub landed: Group,
    pub in_flight: Group,
    pub ended_without_landing: Group,
}

impl Units {
    pub fn each(&self) -> impl Iterator<Item = &UnitCost> {
        [&self.landed, &self.in_flight, &self.ended_without_landing]
            .into_iter()
            .flat_map(|group| &group.units)
    }
}

pub(crate) struct Row {
    pub unit: UnitId,
    pub title: String,
    pub state: String,
    pub attempt: u32,
    entered_state_at: Option<i64>,
}

impl Row {
    pub(crate) fn state(&self) -> anyhow::Result<UnitState> {
        self.state.parse().with_context(|| {
            format!(
                "{} ({}) is in no state wf knows: {}",
                self.title, self.unit, self.state
            )
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Landed,
    InFlight,
    EndedWithoutLanding,
}

impl Place {
    pub(crate) fn of(state: UnitState, landed: bool) -> Place {
        if landed {
            Place::Landed
        } else if in_flight(state) {
            Place::InFlight
        } else {
            Place::EndedWithoutLanding
        }
    }
}

pub(crate) fn open(state_dir: &Path) -> anyhow::Result<(Connection, logdb::Reader)> {
    let (log, state) = (state_dir.join(LOG), state_dir.join(STATE));
    let conn = open_journal(&state)?;
    let reader = logdb::Reader::open(&log, Some(&state))
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    Ok((conn, reader))
}

fn open_journal(state: &Path) -> anyhow::Result<Connection> {
    let open = || {
        let mut conn = Connection::open_with_flags(state, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_handler(Some(os::retry_while_busy))?;
        Ok::<_, rusqlite::Error>(conn)
    };
    open().with_context(|| format!("cannot read the journal at {}", state.display()))
}

pub(crate) fn attempted(conn: &Connection) -> anyhow::Result<Vec<Row>> {
    Ok(conn
        .prepare(
            "SELECT id, title, state, attempt,
               (SELECT max(at) FROM transition WHERE machine = 'unit' AND subject = unit.id
                  AND to_state = unit.state AND from_state != to_state)
             FROM unit WHERE attempt > 0 ORDER BY id",
        )?
        .query_map([], |row| {
            Ok(Row {
                unit: UnitId(row.get(0)?),
                title: row.get(1)?,
                state: row.get(2)?,
                attempt: row.get(3)?,
                entered_state_at: row.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn in_flight(state: UnitState) -> bool {
    match state {
        UnitState::Queued
        | UnitState::Claimed
        | UnitState::Parking
        | UnitState::Dropping
        | UnitState::Requeueing
        | UnitState::Waiting
        | UnitState::ReadyToLand
        | UnitState::Landing
        | UnitState::Recalling => true,
        UnitState::Done | UnitState::Stuck | UnitState::Parked | UnitState::Dropped => false,
    }
}

fn figures(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
    used: &mut HashMap<i64, Figures>,
) -> anyhow::Result<Figures> {
    let counted = tracker::counted_attempts(conn, unit, attempt)?;
    Ok(Figures {
        attempts_counted: counted,
        attempts_not_counted: attempt.saturating_sub(counted),
        ..used.remove(&unit.0).unwrap_or_default()
    })
}

pub fn unit_usage(state_dir: &Path, unit: UnitId) -> anyhow::Result<Figures> {
    let (conn, reader) = open(state_dir)?;
    let attempt = conn.query_row("SELECT attempt FROM unit WHERE id = ?1", [unit.0], |row| {
        row.get(0)
    })?;
    let mut used = sessions::by_unit(&reader, Some(unit))?;
    figures(&conn, unit, attempt, &mut used)
}

pub fn units(state_dir: &Path, since: Option<Timestamp>) -> anyhow::Result<Units> {
    let (conn, reader) = open(state_dir)?;
    let rows = attempted(&conn)?;
    let landed_at: HashMap<UnitId, Timestamp> = tracker::landed_since(&conn, Timestamp::MIN)?
        .into_iter()
        .map(|landed| (landed.unit, landed.at))
        .collect();
    let mut used = sessions::by_unit(&reader, None)?;
    let mut units = Units {
        since,
        ..Units::default()
    };
    for row in rows {
        let landed_at = landed_at.get(&row.unit).copied();
        let (group, ended_at) = match Place::of(row.state()?, landed_at.is_some()) {
            Place::Landed => (&mut units.landed, landed_at),
            Place::InFlight => (&mut units.in_flight, None),
            Place::EndedWithoutLanding => (
                &mut units.ended_without_landing,
                row.entered_state_at
                    .map(Timestamp::from_millisecond)
                    .transpose()?,
            ),
        };
        if ended_at.zip(since).is_some_and(|(at, since)| at < since) {
            continue;
        }
        group.push(UnitCost {
            unit: row.unit,
            figures: figures(&conn, row.unit, row.attempt, &mut used)?,
            title: row.title,
            state: row.state,
        });
    }
    Ok(units)
}
