use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::planned_command::{Event, State};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use store::{Change, Store};

use crate::acting::{Stood, log_owner_action};
use crate::{Acting, Error, OwnerAction, TIMER_ACTOR};

pub const RUNS_LATE_BY_LESS_THAN: SignedDuration = SignedDuration::from_hours(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedCommand {
    pub id: i64,
    pub at: Timestamp,
    pub words: Vec<String>,
    #[serde(serialize_with = "in_words")]
    pub state: State,
    pub planned_by: String,
    pub planned_at: Timestamp,
    pub why: String,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub ended_by: Option<String>,
    pub ended_because: Option<String>,
}

impl PlannedCommand {
    pub fn is_too_late(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) >= RUNS_LATE_BY_LESS_THAN
    }
}

fn in_words<S: serde::Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(state)
}

#[derive(Debug, Serialize, Deserialize)]
struct Plan {
    at: Timestamp,
    words: Vec<String>,
}

fn read(conn: &Connection) -> Result<Vec<PlannedCommand>, Error> {
    type Row = (i64, i64, String, String, String, String);
    let rows: Vec<Row> = conn
        .prepare(
            "SELECT subject, at, to_state, actor, note, detail FROM transition
             WHERE machine = ?1 ORDER BY id",
        )?
        .query_map(params![State::NAME], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut commands: BTreeMap<i64, PlannedCommand> = BTreeMap::new();
    for (id, at, to, actor, note, detail) in rows {
        let corrupt = |value: String| Error::CorruptPlannedCommand { id, value };
        let moved_at = Timestamp::from_millisecond(at).map_err(|_| corrupt(at.to_string()))?;
        let state: State = to.parse().map_err(|_| corrupt(to))?;
        match commands.get_mut(&id) {
            Some(command) => {
                command.state = state;
                if state == State::Running {
                    command.started_at = Some(moved_at);
                }
                if state.is_final() {
                    command.ended_at = Some(moved_at);
                    command.ended_by = Some(actor);
                    command.ended_because = Some(note);
                }
            }
            None => {
                let plan: Plan = serde_json::from_str(&detail).map_err(|_| corrupt(detail))?;
                commands.insert(
                    id,
                    PlannedCommand {
                        id,
                        at: plan.at,
                        words: plan.words,
                        state,
                        planned_by: actor,
                        planned_at: moved_at,
                        why: note,
                        started_at: None,
                        ended_at: None,
                        ended_by: None,
                        ended_because: None,
                    },
                );
            }
        }
    }
    Ok(commands.into_values().collect())
}

fn read_one(conn: &Connection, id: i64) -> Result<PlannedCommand, Error> {
    read(conn)?
        .into_iter()
        .find(|command| command.id == id)
        .ok_or(Error::NoSuchPlannedCommand(id))
}

pub struct PlannedCommands<'store> {
    store: &'store mut Store,
    acting: Acting,
}

impl<'store> PlannedCommands<'store> {
    pub fn new(store: &'store mut Store) -> PlannedCommands<'store> {
        PlannedCommands {
            store,
            acting: Acting::default(),
        }
    }

    pub fn acting(mut self, acting: &Acting) -> PlannedCommands<'store> {
        self.acting = acting.clone();
        self
    }

    pub fn all(&self) -> Result<Vec<PlannedCommand>, Error> {
        read(self.store.sql()?)
    }

    pub fn get(&self, id: i64) -> Result<PlannedCommand, Error> {
        read_one(self.store.sql()?, id)
    }

    pub fn plan(
        &mut self,
        words: &[String],
        at: Timestamp,
        now: Timestamp,
    ) -> Result<PlannedCommand, Error> {
        if at <= now {
            return Err(Error::PlannedForThePast(at));
        }
        let mut change = self.store.change()?;
        let id: i64 = change.sql().query_row(
            "SELECT coalesce(max(subject), 0) + 1 FROM transition WHERE machine = ?1",
            params![State::NAME],
            |row| row.get(0),
        )?;
        let plan = Plan {
            at,
            words: words.to_vec(),
        };
        change.transition(
            id,
            State::INITIAL,
            Event::Plan,
            self.acting.name(),
            self.acting.reason(),
            serde_json::to_value(plan)?,
            now,
        )?;
        let planned = read_one(change.sql(), id)?;
        change.commit()?;
        self.log(OwnerAction::PlanCommand, &planned);
        Ok(planned)
    }

    pub fn cancel(&mut self, id: i64, now: Timestamp) -> Result<PlannedCommand, Error> {
        let mut change = self.store.change()?;
        let state = read_one(change.sql(), id)?.state;
        if state.on(Event::Cancel).is_none() {
            return Err(Error::NotToBeCancelled { id, state });
        }
        let (name, why) = (self.acting.name(), self.acting.reason());
        let cancelled = moved(&mut change, (id, state), Event::Cancel, (name, why), now)?;
        change.commit()?;
        self.log(OwnerAction::CancelPlannedCommand, &cancelled);
        Ok(cancelled)
    }

    pub fn start(&mut self, id: i64, now: Timestamp) -> Result<Option<PlannedCommand>, Error> {
        let mut change = self.store.change()?;
        let found = read_one(change.sql(), id)?;
        if found.state != State::Planned {
            return Ok(None);
        }
        let (event, why) = if found.is_too_late(now) {
            (Event::TooLate, too_late(&found, now))
        } else {
            (Event::Start, String::new())
        };
        let started = moved(
            &mut change,
            (id, found.state),
            event,
            (TIMER_ACTOR, &why),
            now,
        )?;
        change.commit()?;
        Ok(Some(started))
    }

    pub fn end(
        &mut self,
        id: i64,
        event: Event,
        why: &str,
        now: Timestamp,
    ) -> Result<Option<PlannedCommand>, Error> {
        let mut change = self.store.change()?;
        let state = read_one(change.sql(), id)?.state;
        if state.on(event).is_none() {
            return Ok(None);
        }
        let ended = moved(&mut change, (id, state), event, (TIMER_ACTOR, why), now)?;
        change.commit()?;
        Ok(Some(ended))
    }

    fn log(&self, action: OwnerAction, planned: &PlannedCommand) {
        log_owner_action(
            self.acting.name(),
            action,
            self.acting.reason(),
            &[],
            &Stood::PlannedCommand(planned),
        );
    }
}

pub fn too_late(command: &PlannedCommand, now: Timestamp) -> String {
    format!(
        "it was {:#} late, and one {RUNS_LATE_BY_LESS_THAN:#} late or more is not run",
        now.duration_since(command.at)
            .round(jiff::Unit::Second)
            .unwrap_or(SignedDuration::MAX)
    )
}

fn moved(
    change: &mut Change<'_>,
    (id, from): (i64, State),
    event: Event,
    (actor, why): (&str, &str),
    now: Timestamp,
) -> Result<PlannedCommand, Error> {
    change.transition(id, from, event, actor, why, serde_json::json!({}), now)?;
    read_one(change.sql(), id)
}
