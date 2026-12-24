use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::held_watch::{Event, State};
use rusqlite::{Connection, params};
use serde_json::json;

use crate::latest_moves::latest_moves;
use crate::{Error, FACTORY_ACTOR, Tracker, UnitId};

pub const HELD_LONG: SignedDuration = SignedDuration::from_hours(1);

fn long_held(unit: UnitId, since: Timestamp, why: &str) -> String {
    format!(
        "has the highest priority on the queue and has been held back for more than {HELD_LONG:#}, since {since}: it waits on {why}. To let a lane take it while the rest stay held, run `tracker exempt {unit} --note WHY`"
    )
}

impl Tracker<'_> {
    pub fn watch_held(
        &mut self,
        held: &BTreeMap<UnitId, String>,
        first: Option<UnitId>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut change = self.begin()?;
        let mut watched = BTreeMap::new();
        for moved in latest_moves(change.sql(), State::NAME)? {
            let state: State = moved.state()?;
            if state != State::NotHeld {
                watched.insert(UnitId(moved.subject), (state, moved.at()?));
            }
        }
        for (unit, (state, _)) in &watched {
            if !held.contains_key(unit) {
                change.transition(
                    unit.0,
                    *state,
                    Event::LetGo,
                    FACTORY_ACTOR,
                    "",
                    json!({}),
                    now,
                )?;
            }
        }
        for (unit, why) in held {
            match watched.get(unit) {
                None => {
                    change.transition(
                        unit.0,
                        State::INITIAL,
                        Event::Hold,
                        FACTORY_ACTOR,
                        why,
                        json!({}),
                        now,
                    )?;
                }
                Some((State::Held, since))
                    if first == Some(*unit) && now.duration_since(*since) > HELD_LONG =>
                {
                    change.transition(
                        unit.0,
                        State::Held,
                        Event::Tell,
                        FACTORY_ACTOR,
                        &long_held(*unit, *since, why),
                        json!({ "since": since }),
                        now,
                    )?;
                }
                Some(_) => {}
            }
        }
        change.commit()?;
        Ok(())
    }
}

pub(crate) struct HoldTold {
    pub(crate) unit: UnitId,
    pub(crate) title: String,
    pub(crate) at: i64,
    pub(crate) says: String,
}

pub(crate) fn holds_told(conn: &Connection, after: i64, upto: i64) -> Result<Vec<HoldTold>, Error> {
    Ok(conn
        .prepare(
            "SELECT told.subject, unit.title, told.at, told.note FROM transition AS told
             JOIN unit ON unit.id = told.subject
             WHERE told.machine = ?1 AND told.event = ?2 AND told.id > ?3 AND told.id <= ?4
               AND NOT EXISTS (SELECT 1 FROM transition AS let_go
                 WHERE let_go.machine = ?1 AND let_go.subject = told.subject
                   AND let_go.event = ?5 AND let_go.id > told.id)
             ORDER BY told.id",
        )?
        .query_map(
            params![
                State::NAME,
                Event::Tell.to_string(),
                after,
                upto,
                Event::LetGo.to_string()
            ],
            |row| {
                Ok(HoldTold {
                    unit: UnitId(row.get(0)?),
                    title: row.get(1)?,
                    at: row.get(2)?,
                    says: row.get(3)?,
                })
            },
        )?
        .collect::<Result<_, _>>()?)
}
