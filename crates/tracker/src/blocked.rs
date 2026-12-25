use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use machines::unit::Event;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::incidents::{Incident, incidents};
use crate::questions::load_question;
use crate::types::as_text;
use crate::wait_input::{WaitRow, open_waits};
use crate::{Cause, Error, On, QuestionId, Transition, UnitId, transitions_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "on", content = "id", rename_all = "snake_case")]
pub enum Blocker {
    Unit(UnitId),
    Question(QuestionId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitsBy {
    Need,
    Session,
}

impl std::fmt::Display for WaitsBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WaitsBy::Need => f.write_str("needs it"),
            WaitsBy::Session => f.write_str("its session waits on it"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Above {
    pub unit: UnitId,
    pub title: String,
    pub by: WaitsBy,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub above: Vec<Above>,
}

impl Above {
    pub fn lines(above: &[Above], depth: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for one in above {
            lines.push(format!(
                "{}unit {} {:?} {}",
                "  ".repeat(depth),
                one.unit,
                one.title,
                one.by
            ));
            lines.extend(Above::lines(&one.above, depth + 1));
        }
        lines
    }
}

#[derive(Debug, Clone, Default)]
pub struct WaitGraph {
    waited_by: BTreeMap<Blocker, BTreeSet<(UnitId, WaitsBy)>>,
    titles: BTreeMap<UnitId, String>,
}

impl WaitGraph {
    pub fn read(conn: &Connection) -> Result<WaitGraph, Error> {
        let mut graph = WaitGraph::default();
        let needs: Vec<(i64, Option<i64>, Option<i64>)> = conn
            .prepare_cached(
                "SELECT need.unit, need.on_unit, need.on_question FROM need
                 JOIN unit AS waiter ON waiter.id = need.unit
                 LEFT JOIN unit AS needed ON needed.id = need.on_unit
                 LEFT JOIN question ON question.id = need.on_question
                 WHERE waiter.state NOT IN ('done', 'dropped')
                   AND ((need.on_unit IS NOT NULL AND needed.state != 'done')
                     OR (need.on_question IS NOT NULL AND question.resolved_at IS NULL))",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (unit, on_unit, on_question) in needs {
            let blocker = match (on_unit, on_question) {
                (Some(on), _) => Blocker::Unit(UnitId(on)),
                (None, Some(on)) => Blocker::Question(QuestionId(on)),
                (None, None) => continue,
            };
            graph.add(blocker, UnitId(unit), WaitsBy::Need);
        }
        for WaitRow { unit: id, input } in open_waits(conn, "'claimed', 'waiting'")? {
            for on in &input.on {
                let blocker = match on {
                    On::Unit(on) => Blocker::Unit(*on),
                    On::Question(reference) => {
                        Blocker::Question(load_question(conn, reference)?.id)
                    }
                    On::Job(_) | On::Probe { .. } | On::Time(_) => continue,
                };
                graph.add(blocker, id, WaitsBy::Session);
            }
        }
        let waiters: BTreeSet<UnitId> = graph
            .waited_by
            .values()
            .flatten()
            .map(|(unit, _)| *unit)
            .collect();
        for unit in waiters {
            let title: String = conn
                .prepare_cached("SELECT title FROM unit WHERE id = ?1")?
                .query_row(params![unit.0], |row| row.get(0))?;
            graph.titles.insert(unit, title);
        }
        Ok(graph)
    }

    fn add(&mut self, blocker: Blocker, waiter: UnitId, by: WaitsBy) {
        self.waited_by
            .entry(blocker)
            .or_default()
            .insert((waiter, by));
    }

    pub fn above(&self, blocker: Blocker) -> Vec<Above> {
        self.above_from(blocker, &mut BTreeSet::new())
    }

    fn above_from(&self, blocker: Blocker, seen: &mut BTreeSet<UnitId>) -> Vec<Above> {
        let mut found = Vec::new();
        for (unit, by) in self.waited_by.get(&blocker).into_iter().flatten() {
            if !seen.insert(*unit) {
                continue;
            }
            found.push(Above {
                unit: *unit,
                title: self.titles.get(unit).cloned().unwrap_or_default(),
                by: *by,
                above: self.above_from(Blocker::Unit(*unit), seen),
            });
        }
        found
    }

    pub fn count_above(&self, blocker: Blocker) -> u32 {
        fn count(above: &[Above]) -> u32 {
            above
                .iter()
                .map(|one| count(&one.above).saturating_add(1))
                .fold(0, u32::saturating_add)
        }
        count(&self.above(blocker))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StuckUnit {
    pub incident: Option<i64>,
    pub cause: Cause,
    pub unit: UnitId,
    pub title: String,
    pub why: String,
    pub since: Timestamp,
    pub in_a_row: u32,
    pub tried: Vec<Tried>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tried {
    #[serde(serialize_with = "as_text")]
    pub event: Event,
    pub actor: String,
    pub at: Timestamp,
    pub note: String,
}

impl From<Transition> for Tried {
    fn from(moved: Transition) -> Tried {
        Tried {
            event: moved.event,
            actor: moved.actor,
            at: moved.at,
            note: moved.note,
        }
    }
}

pub fn stuck_units(conn: &Connection) -> Result<Vec<StuckUnit>, Error> {
    let ids: Vec<(i64, String)> = conn
        .prepare_cached("SELECT id, title FROM unit WHERE state = 'stuck' ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let incidents = incidents(conn)?;
    ids.into_iter()
        .map(|(id, title)| stuck_unit(conn, &incidents, UnitId(id), title))
        .collect()
}

fn stuck_unit(
    conn: &Connection,
    incidents: &[Incident],
    unit: UnitId,
    title: String,
) -> Result<StuckUnit, Error> {
    let mut stuck = StuckUnit {
        incident: None,
        cause: Cause::default(),
        unit,
        title,
        why: String::new(),
        since: Timestamp::UNIX_EPOCH,
        in_a_row: 0,
        tried: Vec::new(),
    };
    let mut after_this_stick = Vec::new();
    for moved in transitions_of(conn, unit)?.into_iter().rev() {
        match moved.event {
            Event::Escalate => {
                if stuck.in_a_row == 0 {
                    stuck.incident = incidents
                        .iter()
                        .find(|incident| incident.holds(moved.id))
                        .map(|incident| incident.id);
                    stuck.cause = moved.cause;
                    stuck.why = moved.note;
                    stuck.since = moved.at;
                } else if moved.cause != stuck.cause {
                    break;
                }
                stuck.in_a_row = stuck.in_a_row.saturating_add(1);
                stuck.tried.append(&mut after_this_stick);
            }
            Event::Requeue | Event::Note | Event::Edit => after_this_stick.push(Tried::from(moved)),
            Event::HandOff | Event::Finish | Event::Land => break,
            _ => {}
        }
    }
    stuck.tried.reverse();
    Ok(stuck)
}
