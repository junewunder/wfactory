use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Cause, Error, Requeued, UnitId};

pub const INCIDENT_GAP: SignedDuration = SignedDuration::from_mins(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IncidentUnit {
    pub unit: UnitId,
    pub title: String,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stuck_again: Option<Requeued>,
}

#[derive(Debug, Clone)]
pub(crate) struct Escalation {
    pub(crate) id: i64,
    pub(crate) at: Timestamp,
    pub(crate) stuck: IncidentUnit,
}

#[derive(Debug, Clone)]
pub(crate) struct Incident {
    pub(crate) id: i64,
    pub(crate) cause: Cause,
    pub(crate) escalations: Vec<Escalation>,
}

impl Incident {
    pub(crate) fn holds(&self, transition: i64) -> bool {
        self.escalations
            .iter()
            .any(|escalation| escalation.id == transition)
    }

    fn is_continued_at(&self, at: Timestamp) -> bool {
        self.escalations
            .last()
            .is_some_and(|last| at.duration_since(last.at) <= INCIDENT_GAP)
    }
}

pub(crate) fn incidents(conn: &Connection) -> Result<Vec<Incident>, Error> {
    let rows: Vec<(i64, i64, String, i64, String, String)> = conn
        .prepare_cached(
            "SELECT transition.id, transition.subject, unit.title, transition.at, transition.note,
               transition.detail -> '$.cause'
             FROM transition JOIN unit ON unit.id = transition.subject
             WHERE transition.machine = ?1 AND transition.event = ?2
               AND json_type(transition.detail, '$.cause') IS NOT NULL
             ORDER BY transition.id",
        )?
        .query_map(params![State::NAME, Event::Escalate.to_string()], |row| {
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
    let mut found: Vec<Incident> = Vec::new();
    for (id, unit, title, at, why, cause) in rows {
        let cause: Cause = serde_json::from_str(&cause)?;
        if !cause.is_machine_wide() {
            continue;
        }
        let at = Timestamp::from_millisecond(at).map_err(|_| Error::CorruptTime {
            table: "transition",
            column: "at",
            value: at,
        })?;
        let escalation = Escalation {
            id,
            at,
            stuck: IncidentUnit {
                unit: UnitId(unit),
                title,
                why,
                stuck_again: None,
            },
        };
        match found
            .iter_mut()
            .rev()
            .find(|incident| incident.cause == cause)
            .filter(|incident| incident.is_continued_at(at))
        {
            Some(incident) => incident.escalations.push(escalation),
            None => found.push(Incident {
                id,
                cause,
                escalations: vec![escalation],
            }),
        }
    }
    Ok(found)
}
