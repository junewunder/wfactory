use jiff::Timestamp;
use machines::unit::Event;
use rusqlite::Connection;
use serde::Serialize;

use crate::types::as_text;
use crate::{Error, OWNER_ACTOR, Transition, Tried, UnitId, transitions_of};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndedAttempt {
    pub attempt: u32,
    #[serde(serialize_with = "as_text")]
    pub event: Event,
    pub at: Timestamp,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BeforeAttempt {
    pub ended: Vec<EndedAttempt>,
    pub owner_said: Vec<Tried>,
}

fn is_for_the_owner(moved: &Transition) -> bool {
    moved.actor == OWNER_ACTOR
        || (matches!(
            moved.event,
            Event::Requeue
                | Event::Park
                | Event::Unpark
                | Event::Recall
                | Event::Note
                | Event::Edit
        ) && !crate::acting::is_part_of_wf(&moved.actor))
}

pub fn before_attempt(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<BeforeAttempt, Error> {
    let mut before = BeforeAttempt::default();
    let earlier = transitions_of(conn, unit)?
        .into_iter()
        .rev()
        .filter(|moved| moved.attempt < attempt);
    for moved in earlier {
        match moved.event {
            Event::HandOff | Event::Finish | Event::Land => break,
            Event::Release | Event::Expire | Event::Escalate | Event::Refuse | Event::Stop => {
                before.ended.push(EndedAttempt {
                    attempt: moved.attempt,
                    event: moved.event,
                    at: moved.at,
                    why: moved.note,
                });
            }
            _ if is_for_the_owner(&moved) && !moved.note.is_empty() => {
                before.owner_said.push(Tried::from(moved));
            }
            _ => {}
        }
    }
    before.ended.reverse();
    before.owner_said.reverse();
    Ok(before)
}
