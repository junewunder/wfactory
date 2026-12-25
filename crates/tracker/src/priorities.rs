use jiff::Timestamp;
use machines::Machine;
use machines::kept_priority::{Event, State};
use machines::unit;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Change;

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::latest_moves::latest_moves;
use crate::{Error, OwnerAction, TRACKER_ACTOR, Tracker, Unit, UnitId, load};

const OF_AN_ISSUE_WITH_NO_UNIT: i64 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewPriority {
    Exactly(i64),
    First,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptPriority {
    pub key: String,
    pub priority: i64,
    pub by: String,
    pub at: Timestamp,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Prioritized {
    Unit(Box<Unit>),
    Issue(KeptPriority),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedIssue {
    pub key: String,
    pub at: Timestamp,
}

#[derive(Serialize, Deserialize)]
struct Detail {
    key: String,
    priority: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit: Option<i64>,
}

struct Known {
    subject: i64,
    state: State,
    kept: KeptPriority,
}

fn known(conn: &Connection) -> Result<Vec<Known>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let Detail { key, priority, .. } = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            Ok(Known {
                subject: moved.subject,
                state: moved.state()?,
                kept: KeptPriority {
                    key,
                    priority,
                    by: moved.actor.clone(),
                    at: moved.at()?,
                    why: moved.note.clone(),
                },
            })
        })
        .collect()
}

pub fn kept_priorities(conn: &Connection) -> Result<Vec<KeptPriority>, Error> {
    Ok(known(conn)?
        .into_iter()
        .filter(|known| known.state == State::Kept)
        .map(|known| known.kept)
        .collect())
}

pub(crate) fn give_kept_priority(
    change: &mut Change<'_>,
    key: &str,
    id: UnitId,
    now: Timestamp,
) -> Result<Option<i64>, Error> {
    let Some(known) = known(change.sql())?
        .into_iter()
        .find(|known| known.state == State::Kept && known.kept.key == key)
    else {
        return Ok(None);
    };
    let priority = known.kept.priority;
    change.transition(
        known.subject,
        known.state,
        Event::GiveToUnit,
        TRACKER_ACTOR,
        "",
        serde_json::to_value(Detail {
            key: key.to_owned(),
            priority,
            unit: Some(id.0),
        })?,
        now,
    )?;
    let given = change.sql().execute(
        "UPDATE unit SET priority = ?1 WHERE id = ?2 AND priority = 0",
        params![priority, id.0],
    )?;
    Ok((given > 0).then_some(priority))
}

fn above_all_that_waits(
    conn: &Connection,
    of_unit: Option<UnitId>,
    of_key: Option<&str>,
    own: i64,
) -> Result<i64, Error> {
    let of_units: Option<i64> = conn.query_row(
        "SELECT max(priority) FROM unit WHERE state = ?1 AND id IS NOT ?2",
        params![unit::State::Queued.to_string(), of_unit.map(|id| id.0)],
        |row| row.get(0),
    )?;
    let highest = kept_priorities(conn)?
        .into_iter()
        .filter(|kept| Some(kept.key.as_str()) != of_key)
        .map(|kept| kept.priority)
        .chain(of_units)
        .fold(OF_AN_ISSUE_WITH_NO_UNIT, i64::max);
    let above = highest.checked_add(1).ok_or(Error::NoPriorityIsHigher)?;
    Ok(own.max(above))
}

fn set_on_unit(change: &Change<'_>, id: UnitId, new: NewPriority) -> Result<(Unit, i64), Error> {
    let before = load(change.sql(), id)?;
    let priority = match new {
        NewPriority::Exactly(priority) => priority,
        NewPriority::First => above_all_that_waits(change.sql(), Some(id), None, before.priority)?,
    };
    change.sql().execute(
        "UPDATE unit SET priority = ?1 WHERE id = ?2",
        params![priority, id.0],
    )?;
    Ok((before, priority))
}

impl Tracker<'_> {
    pub fn prioritize(&mut self, id: UnitId, priority: i64) -> Result<Unit, Error> {
        self.prioritize_unit(id, NewPriority::Exactly(priority))
    }

    pub fn prioritize_unit(&mut self, id: UnitId, new: NewPriority) -> Result<Unit, Error> {
        let acting = self.acting.clone();
        let change = self.begin()?;
        let (before, priority) = set_on_unit(&change, id, new)?;
        let stood = UnitStood::read(change.sql(), id)?;
        change.commit()?;
        tracing::info!(
            name: "unit.prioritized",
            machine = unit::State::NAME,
            id = id.0,
            from = before.priority,
            to = priority,
            "unit.prioritized"
        );
        log_owner_action(
            acting.name(),
            OwnerAction::Prioritize,
            acting.reason(),
            &[],
            &Stood::Unit(&stood),
        );
        Ok(Unit { priority, ..before })
    }

    pub fn prioritize_issue(
        &mut self,
        key: &str,
        new: NewPriority,
        now: Timestamp,
    ) -> Result<Prioritized, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        let unit = change
            .sql()
            .query_row(
                "SELECT id FROM unit WHERE key = ?1 AND state != ?2 ORDER BY id DESC LIMIT 1",
                params![key, unit::State::Dropped.to_string()],
                |row| row.get(0).map(UnitId),
            )
            .optional()?;
        if let Some(id) = unit {
            drop(change);
            let unit = self.prioritize_unit(id, new)?;
            return Ok(Prioritized::Unit(Box::new(unit)));
        }
        let all = known(change.sql())?;
        let before = all.iter().find(|known| known.kept.key == key);
        let own = before
            .filter(|known| known.state == State::Kept)
            .map_or(OF_AN_ISSUE_WITH_NO_UNIT, |known| known.kept.priority);
        let priority = match new {
            NewPriority::Exactly(priority) => priority,
            NewPriority::First => above_all_that_waits(change.sql(), None, Some(key), own)?,
        };
        let subject = match before {
            Some(known) => known.subject,
            None => all.iter().map(|known| known.subject).max().unwrap_or(0) + 1,
        };
        change.transition(
            subject,
            before.map_or(State::INITIAL, |known| known.state),
            Event::Keep,
            acting.name(),
            acting.reason(),
            serde_json::to_value(Detail {
                key: key.to_owned(),
                priority,
                unit: None,
            })?,
            now,
        )?;
        change.commit()?;
        let kept = KeptPriority {
            key: key.to_owned(),
            priority,
            by: acting.name().to_owned(),
            at: now,
            why: acting.reason().to_owned(),
        };
        log_owner_action(
            acting.name(),
            OwnerAction::Prioritize,
            acting.reason(),
            &[],
            &Stood::KeptPriority(&kept),
        );
        Ok(Prioritized::Issue(kept))
    }

    pub fn kept_priorities(&self) -> Result<Vec<KeptPriority>, Error> {
        kept_priorities(self.store.sql()?)
    }

    pub fn end_kept_priorities(
        &mut self,
        closed: &[ClosedIssue],
        now: Timestamp,
    ) -> Result<Vec<String>, Error> {
        let closed_since = |kept: &KeptPriority| {
            closed
                .iter()
                .any(|issue| issue.key == kept.key && issue.at > kept.at)
        };
        if !self.kept_priorities()?.iter().any(closed_since) {
            return Ok(Vec::new());
        }
        let mut change = self.begin()?;
        let mut ended = Vec::new();
        for known in known(change.sql())? {
            if known.state != State::Kept || !closed_since(&known.kept) {
                continue;
            }
            change.transition(
                known.subject,
                known.state,
                Event::IssueClosed,
                TRACKER_ACTOR,
                "the issue was closed after the priority was set",
                serde_json::to_value(Detail {
                    key: known.kept.key.clone(),
                    priority: known.kept.priority,
                    unit: None,
                })?,
                now,
            )?;
            ended.push(known.kept.key);
        }
        change.commit()?;
        Ok(ended)
    }
}
