use std::collections::BTreeMap;
use std::fmt::Display;

use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Cause, Error, UnitId, transitions_of};

pub(crate) fn instead_of_a_requeue(id: UnitId, state: State) -> String {
    let once_parked =
        format!("once it is parked, `tracker unpark {id} --note TEXT` queues it again");
    let like_it = format!("`tracker add --like {id}` adds a unit like it");
    match state {
        State::Queued => format!(
            "it is in the queue already. `tracker note {id} TEXT` keeps a note for its next attempt, and `tracker prioritize {id}` moves it in the queue"
        ),
        State::Requeueing => format!(
            "it was requeued already, and is queued once its lane has stopped the attempt. `tracker note {id} TEXT` keeps a further note then"
        ),
        State::Waiting => format!(
            "its attempt waits and no lane works on it. `tracker park {id}` ends the attempt, and {once_parked}"
        ),
        State::ReadyToLand => format!(
            "its sessions are over and its work waits to land. `tracker park {id}` takes it back, and {once_parked}"
        ),
        State::Landing => format!(
            "its sessions are over and its work is being landed. `tracker recall {id}` stops that, and {once_parked}"
        ),
        State::Parking | State::Recalling => once_parked,
        State::Parked => format!("`tracker unpark {id} --note TEXT` queues it again"),
        State::Done => format!(
            "its work is over. `tracker undo {id} --note WHY` takes out what it landed, and {like_it}"
        ),
        State::Dropping | State::Dropped => format!("it is not worked again. {like_it}"),
        State::Claimed | State::Stuck => String::from("requeue it as it stands"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Requeued {
    pub actor: String,
    pub at: Timestamp,
    pub note: String,
}

impl Display for Requeued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} requeued it at {}",
            crate::actor_in_words(&self.actor),
            self.at
        )?;
        if self.note.is_empty() {
            Ok(())
        } else {
            write!(f, " ({:?})", self.note)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StuckAgain {
    pub(crate) cause: Cause,
    pub(crate) requeued: Requeued,
}

#[derive(Debug, Default)]
pub(crate) struct RequeueEnds {
    pub(crate) worked: BTreeMap<i64, Requeued>,
    pub(crate) stuck_again: BTreeMap<i64, StuckAgain>,
}

struct Latest {
    requeued: Requeued,
    stuck_before: Cause,
    is_told: bool,
}

pub(crate) fn requeue_ends(conn: &Connection, after: i64, to: i64) -> Result<RequeueEnds, Error> {
    let units: Vec<i64> = conn
        .prepare_cached(
            "SELECT DISTINCT moved.subject FROM transition AS moved
             WHERE moved.machine = ?1 AND moved.id > ?2 AND moved.id <= ?3
               AND moved.event IN ('hand_off', 'finish', 'land', 'escalate')
               AND EXISTS (SELECT 1 FROM transition AS requeued
                 WHERE requeued.machine = ?1 AND requeued.subject = moved.subject
                   AND requeued.event = 'requeue' AND requeued.from_state = 'stuck' AND requeued.id < moved.id)",
        )?
        .query_map(params![State::NAME, after, to], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut ends = RequeueEnds::default();
    for unit in units {
        read_unit(conn, UnitId(unit), &mut ends)?;
    }
    Ok(ends)
}

fn read_unit(conn: &Connection, unit: UnitId, ends: &mut RequeueEnds) -> Result<(), Error> {
    let mut stuck_for = Cause::default();
    let mut latest: Option<Latest> = None;
    for moved in transitions_of(conn, unit)? {
        match moved.event {
            Event::Requeue if moved.from == State::Stuck => {
                latest = Some(Latest {
                    requeued: Requeued {
                        actor: moved.actor,
                        at: moved.at,
                        note: moved.note,
                    },
                    stuck_before: stuck_for.clone(),
                    is_told: false,
                });
            }
            Event::Escalate => {
                if let Some(latest) = &mut latest {
                    latest.is_told = true;
                    if latest.stuck_before == moved.cause {
                        ends.stuck_again.insert(
                            moved.id,
                            StuckAgain {
                                cause: moved.cause.clone(),
                                requeued: latest.requeued.clone(),
                            },
                        );
                    }
                }
                stuck_for = moved.cause;
            }
            Event::HandOff | Event::Finish | Event::Land => {
                if let Some(latest) = &mut latest
                    && !latest.is_told
                {
                    latest.is_told = true;
                    ends.worked.insert(moved.id, latest.requeued.clone());
                }
            }
            _ => {}
        }
    }
    Ok(())
}
