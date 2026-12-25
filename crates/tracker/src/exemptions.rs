use jiff::Timestamp;
use machines::Machine;
use machines::hold_exemption::{Event, State};
use machines::unit;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::acting::{Stood, log_owner_action};
use crate::latest_moves::latest_moves;
use crate::{Acting, Error, OwnerAction, Tracker, UnitId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exemption {
    pub key: String,
    pub unit: Option<UnitId>,
    pub title: Option<String>,
    pub by: String,
    pub at: Timestamp,
    pub why: String,
}

#[derive(Serialize, Deserialize)]
struct Detail {
    key: String,
}

struct Kept {
    subject: i64,
    state: State,
    unit_is_done: bool,
    exemption: Exemption,
}

fn unit_under(
    conn: &Connection,
    key: &str,
) -> Result<Option<(UnitId, String, unit::State)>, Error> {
    let found: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, title, state FROM unit WHERE key = ?1 AND state != ?2 ORDER BY id DESC LIMIT 1",
            params![key, unit::State::Dropped.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    found
        .map(|(id, title, state)| {
            let id = UnitId(id);
            let state = state.parse().map_err(|_| Error::Corrupt {
                id,
                column: "state",
                value: state,
            })?;
            Ok((id, title, state))
        })
        .transpose()
}

fn kept(conn: &Connection) -> Result<Vec<Kept>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let detail: Detail = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            let unit = unit_under(conn, &detail.key)?;
            Ok(Kept {
                subject: moved.subject,
                state: moved.state()?,
                unit_is_done: matches!(unit, Some((_, _, unit::State::Done))),
                exemption: Exemption {
                    key: detail.key,
                    unit: unit.as_ref().map(|(id, _, _)| *id),
                    title: unit.map(|(_, title, _)| title),
                    by: moved.actor.clone(),
                    at: moved.at()?,
                    why: moved.note.clone(),
                },
            })
        })
        .collect()
}

pub fn exemptions(conn: &Connection) -> Result<Vec<Exemption>, Error> {
    Ok(kept(conn)?
        .into_iter()
        .filter(|kept| kept.state == State::Exempt && !kept.unit_is_done)
        .map(|kept| kept.exemption)
        .collect())
}

fn refuse_to_move(
    conn: &Connection,
    all: &[Kept],
    unit: Option<&(UnitId, String, unit::State)>,
    key: &str,
    event: Event,
) -> Result<(), Error> {
    let stands = all
        .iter()
        .find(|kept| kept.exemption.key == key && kept.state == State::Exempt);
    match (event, stands, unit) {
        (Event::Exempt, _, Some((id, title, unit::State::Done))) => Err(Error::ExemptsNothing {
            id: *id,
            title: title.clone(),
        }),
        (Event::Exempt, Some(kept), _) => Err(Error::AlreadyExempt {
            key: key.to_owned(),
            by: kept.exemption.by.clone(),
            why: kept.exemption.why.clone(),
        }),
        (Event::Exempt, None, _) | (Event::TakeBack, Some(_), _) => Ok(()),
        (Event::TakeBack, None, _) => Err(Error::NotExempt {
            key: key.to_owned(),
            has: match exemptions(conn)?.as_slice() {
                [] => String::from("none"),
                exempt => exempt
                    .iter()
                    .map(|exemption| exemption.key.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            },
        }),
    }
}

fn with_a_reason(acting: &Acting) -> Result<(), Error> {
    if acting.reason().trim().is_empty() {
        return Err(Error::ExemptionWithoutReason);
    }
    Ok(())
}

impl Tracker<'_> {
    pub fn check_exempt(&self, key: &str, acting: &Acting) -> Result<(), Error> {
        with_a_reason(acting)?;
        self.check_move(key, Event::Exempt)
    }

    pub fn check_unexempt(&self, key: &str) -> Result<(), Error> {
        self.check_move(key, Event::TakeBack)
    }

    fn check_move(&self, key: &str, event: Event) -> Result<(), Error> {
        let conn = self.store.sql()?;
        let unit = unit_under(conn, key)?;
        refuse_to_move(conn, &kept(conn)?, unit.as_ref(), key, event)
    }

    pub fn exemptions(&self) -> Result<Vec<Exemption>, Error> {
        exemptions(self.store.sql()?)
    }

    pub fn exempt(&mut self, key: &str, now: Timestamp) -> Result<Exemption, Error> {
        with_a_reason(&self.acting)?;
        self.move_exemption(key, Event::Exempt, OwnerAction::Exempt, now)
    }

    pub fn unexempt(&mut self, key: &str, now: Timestamp) -> Result<Exemption, Error> {
        self.move_exemption(key, Event::TakeBack, OwnerAction::Unexempt, now)
    }

    fn move_exemption(
        &mut self,
        key: &str,
        event: Event,
        action: OwnerAction,
        now: Timestamp,
    ) -> Result<Exemption, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        let all = kept(change.sql())?;
        let before = all.iter().find(|kept| kept.exemption.key == key);
        let unit = unit_under(change.sql(), key)?;
        refuse_to_move(change.sql(), &all, unit.as_ref(), key, event)?;
        let subject = match before {
            Some(kept) => kept.subject,
            None => all.iter().map(|kept| kept.subject).max().unwrap_or(0) + 1,
        };
        change.transition(
            subject,
            before.map_or(State::INITIAL, |kept| kept.state),
            event,
            acting.name(),
            acting.reason(),
            serde_json::to_value(Detail {
                key: key.to_owned(),
            })?,
            now,
        )?;
        change.commit()?;
        let exemption = Exemption {
            key: key.to_owned(),
            unit: unit.as_ref().map(|(id, _, _)| *id),
            title: unit.map(|(_, title, _)| title),
            by: acting.name().to_owned(),
            at: now,
            why: acting.reason().to_owned(),
        };
        log_owner_action(
            acting.name(),
            action,
            acting.reason(),
            &[],
            &Stood::Exemption(&exemption),
        );
        Ok(exemption)
    }
}
