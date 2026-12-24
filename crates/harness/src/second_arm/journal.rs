use std::collections::{HashMap, HashSet};

use lane::{OBSERVE_STEP, REVIEW_STEP, SESSION_STEP};
use rusqlite::{Connection, OptionalExtension, named_params};
use tracker::PULL_REQUEST_STEP;
use wf::anyhow::{Context, Result};
use wf::{Timestamp, UnitId, UnitState};

use crate::handed_over::FINDINGS_STEP;
use crate::second_arm::share::{LATEST, Record, Records};
use crate::second_arm::{OBSERVED, Picked, SecondArm};

const GATHER_STEP: &str = "gather";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Began {
    WithAPick,
    WithoutAPick,
    NotYet {
        picked_before: bool,
        worked_before: bool,
    },
}

impl Began {
    pub fn picks(self, compares: bool) -> bool {
        match self {
            Began::WithAPick => true,
            Began::WithoutAPick => false,
            Began::NotYet {
                picked_before,
                worked_before,
            } => picked_before || (compares && !worked_before),
        }
    }
}

pub fn began(conn: &Connection, unit: UnitId, attempt: u32) -> Result<Began> {
    let (picks, gathered, worked_before): (bool, bool, bool) = conn.query_row(
        "SELECT
           EXISTS (SELECT 1 FROM effect WHERE unit = :unit AND attempt = :attempt
                   AND kind = :observe AND json_extract(input, '$.name') = :picked),
           EXISTS (SELECT 1 FROM effect WHERE unit = :unit AND attempt = :attempt AND kind = :gather),
           EXISTS (SELECT 1 FROM effect WHERE unit = :unit AND attempt < :attempt AND kind = :session)",
        named_params! {
            ":unit": unit.0,
            ":attempt": attempt,
            ":observe": OBSERVE_STEP,
            ":picked": OBSERVED,
            ":gather": GATHER_STEP,
            ":session": SESSION_STEP,
        },
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(if picks {
        Began::WithAPick
    } else if gathered {
        Began::WithoutAPick
    } else {
        Began::NotYet {
            picked_before: picked(conn, unit)?.is_some(),
            worked_before,
        }
    })
}

pub fn picked(conn: &Connection, unit: UnitId) -> Result<Option<Picked>> {
    let first: Option<String> = conn
        .query_row(
            "SELECT json_extract(result, '$.value') FROM effect
             WHERE unit = :unit AND kind = :observe AND json_extract(input, '$.name') = :picked
               AND json_extract(result, '$.value.arm') IS NOT NULL
             ORDER BY id LIMIT 1",
            named_params! { ":unit": unit.0, ":observe": OBSERVE_STEP, ":picked": OBSERVED },
            |row| row.get(0),
        )
        .optional()?;
    first
        .map(|picked| {
            serde_json::from_str(&picked)
                .with_context(|| format!("the journal holds the pick {picked} for unit {unit}"))
        })
        .transpose()
}

pub fn units_picked_for(conn: &Connection) -> Result<HashSet<UnitId>> {
    let mut query = conn.prepare(
        "SELECT DISTINCT unit FROM effect
         WHERE kind = :observe AND json_extract(input, '$.name') = :picked
           AND json_extract(result, '$.value.arm') IS NOT NULL",
    )?;
    let units = query
        .query_map(
            named_params! { ":observe": OBSERVE_STEP, ":picked": OBSERVED },
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?;
    Ok(units)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    Landed { at: i64 },
    Stuck { at: i64 },
}

impl Finished {
    fn at(self) -> i64 {
        match self {
            Finished::Landed { at } | Finished::Stuck { at } => at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Worked {
    pub unit: UnitId,
    pub picked: Picked,
    pub first_taken_at: Option<i64>,
    pub sent_back: bool,
    pub finished: Option<Finished>,
    pub landed_as: Option<String>,
}

impl Worked {
    pub fn landed_at(&self) -> Option<i64> {
        match self.finished? {
            Finished::Landed { at } => Some(at),
            Finished::Stuck { .. } => None,
        }
    }

    pub fn is_clean(&self) -> bool {
        self.landed_at().is_some() && !self.sent_back
    }
}

pub fn worked(conn: &Connection) -> Result<Vec<Worked>> {
    let landed: HashMap<UnitId, (i64, Option<String>)> =
        tracker::landed_since(conn, Timestamp::MIN)?
            .into_iter()
            .map(|landed| (landed.unit, (landed.at.as_millisecond(), landed.commit)))
            .collect();
    let mut query = conn.prepare(
        "WITH first_pick AS (
           SELECT unit, min(id) AS id FROM effect
           WHERE kind = :observe AND json_extract(input, '$.name') = :picked
             AND json_extract(result, '$.value.arm') IS NOT NULL
           GROUP BY unit
         )
         SELECT unit.id, json_extract(pick.result, '$.value'), unit.state,
           (SELECT min(at) FROM transition
            WHERE machine = 'unit' AND subject = unit.id AND to_state = 'claimed'),
           (SELECT max(at) FROM transition
            WHERE machine = 'unit' AND subject = unit.id AND to_state = 'stuck'),
           EXISTS (SELECT 1 FROM effect AS step
             WHERE step.unit = unit.id AND (
               step.kind = :findings
               OR (step.kind = :review AND json_extract(step.result, '$.reviewed') IN ('fix', 'another_approach'))
               OR (step.kind = :check AND json_extract(step.result, '$.verdict') = 'fail'
                   AND :session = (
                     SELECT next.kind FROM effect AS next
                     WHERE next.unit = step.unit AND next.attempt = step.attempt
                       AND next.seq > step.seq AND next.kind IN (:session, :review, :opened)
                     ORDER BY next.seq LIMIT 1))))
         FROM first_pick JOIN effect AS pick ON pick.id = first_pick.id
           JOIN unit ON unit.id = first_pick.unit
         ORDER BY first_pick.id",
    )?;
    let mut rows = query.query(named_params! {
        ":observe": OBSERVE_STEP,
        ":picked": OBSERVED,
        ":findings": FINDINGS_STEP,
        ":review": REVIEW_STEP,
        ":check": lane::CHECK_STEP,
        ":session": SESSION_STEP,
        ":opened": PULL_REQUEST_STEP,
    })?;
    let mut worked = Vec::new();
    while let Some(row) = rows.next()? {
        let unit = UnitId(row.get(0)?);
        let state: String = row.get(2)?;
        let stuck_at: Option<i64> = row.get(4)?;
        let (landed_at, landed_as) = landed.get(&unit).cloned().unzip();
        let is_stuck = state.parse::<UnitState>()? == UnitState::Stuck;
        worked.push(Worked {
            unit,
            picked: serde_json::from_str(row.get_ref(1)?.as_str()?)?,
            first_taken_at: row.get(3)?,
            sent_back: row.get(5)?,
            finished: match landed_at {
                Some(at) => Some(Finished::Landed { at }),
                None => stuck_at
                    .filter(|_| is_stuck)
                    .map(|at| Finished::Stuck { at }),
            },
            landed_as: landed_as.flatten(),
        });
    }
    Ok(worked)
}

pub fn records(conn: &Connection, set: &SecondArm) -> Result<Records> {
    Ok(records_since_set(&worked(conn)?, set))
}

pub fn records_since_set(worked: &[Worked], set: &SecondArm) -> Records {
    let mut since_set: Vec<&Worked> = worked
        .iter()
        .rev()
        .take_while(|unit| unit.picked.second == set.name && unit.picked.share_set == set.share)
        .collect();
    since_set.sort_by_key(|unit| std::cmp::Reverse(unit.finished.map(Finished::at)));
    let latest = |under_second: bool| {
        since_set
            .iter()
            .filter(|unit| unit.finished.is_some())
            .filter(|unit| (unit.picked.arm == set.name) == under_second)
            .take(LATEST)
            .fold(Record::default(), |record, unit| Record {
                finished: record.finished + 1,
                clean: record.clean + usize::from(unit.is_clean()),
            })
    };
    Records {
        current: latest(false),
        second: latest(true),
    }
}
