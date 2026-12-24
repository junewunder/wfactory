use jiff::Timestamp;
use machines::Machine;
use machines::hold_exemption::{Event, State};
use machines::unit;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::acting::{Stood, log_owner_action};
use crate::latest_moves::latest_moves;
use crate::{Error, OwnerAction, Tracker, UnitId};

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

impl Tracker<'_> {
    pub fn exemptions(&self) -> Result<Vec<Exemption>, Error> {
        exemptions(self.store.sql()?)
    }

    pub fn exempt(&mut self, key: &str, now: Timestamp) -> Result<Exemption, Error> {
        if self.acting.reason().trim().is_empty() {
            return Err(Error::ExemptionWithoutReason);
        }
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
        match (event, before.map(|kept| (kept.state, &kept.exemption))) {
            (Event::Exempt, Some((State::Exempt, exemption))) => {
                return Err(Error::AlreadyExempt {
                    key: key.to_owned(),
                    by: exemption.by.clone(),
                    why: exemption.why.clone(),
                });
            }
            (Event::Exempt, _) => {
                if let Some((id, title, unit::State::Done)) = unit {
                    return Err(Error::ExemptsNothing { id, title });
                }
            }
            (Event::TakeBack, Some((State::Exempt, _))) => {}
            (Event::TakeBack, _) => {
                return Err(Error::NotExempt {
                    key: key.to_owned(),
                    has: match exemptions(change.sql())?.as_slice() {
                        [] => String::from("none"),
                        exempt => exempt
                            .iter()
                            .map(|exemption| exemption.key.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                    },
                });
            }
        }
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
