use jiff::Timestamp;
use machines::Machine;
use machines::kept_priority::{Event, State};
use machines::unit;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Change;

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::added::open_under_key;
use crate::latest_moves::latest_moves;
use crate::{Acting, Error, OwnerAction, TRACKER_ACTOR, Tracker, Unit, UnitId, load};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    set_at: Option<Timestamp>,
}

struct Known {
    subject: i64,
    state: State,
    kept: KeptPriority,
    unit: Option<UnitId>,
}

impl Known {
    fn closed_since_it_was_set(&self, closed: &[ClosedIssue]) -> bool {
        self.state.on(Event::IssueClosed).is_some()
            && closed
                .iter()
                .any(|issue| issue.key == self.kept.key && issue.at > self.kept.at)
    }
}

fn known(conn: &Connection) -> Result<Vec<Known>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let Detail {
                key,
                priority,
                unit,
                set_at,
            } = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            Ok(Known {
                subject: moved.subject,
                state: moved.state()?,
                kept: KeptPriority {
                    key,
                    priority,
                    by: moved.actor.clone(),
                    at: set_at.map_or_else(|| moved.at(), Ok)?,
                    why: moved.note.clone(),
                },
                unit: unit.map(UnitId),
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
            set_at: Some(known.kept.at),
        })?,
        now,
    )?;
    let given = change.sql().execute(
        "UPDATE unit SET priority = ?1 WHERE id = ?2 AND priority = 0",
        params![priority, id.0],
    )?;
    Ok((given > 0).then_some(priority))
}

pub(crate) fn unit_under(conn: &Connection, key: &str) -> Result<Option<UnitId>, Error> {
    Ok(conn
        .query_row(
            "SELECT id FROM unit WHERE key = ?1 AND state != ?2 ORDER BY id DESC LIMIT 1",
            params![key, unit::State::Dropped.to_string()],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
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

fn subject_of(all: &[Known], of_key: Option<&Known>) -> i64 {
    of_key.map_or_else(
        || all.iter().map(|known| known.subject).max().unwrap_or(0) + 1,
        |known| known.subject,
    )
}

fn remember_on_unit(
    change: &mut Change<'_>,
    acting: &Acting,
    unit: &Unit,
    priority: i64,
    now: Timestamp,
) -> Result<(), Error> {
    let Some(key) = unit.key.as_deref() else {
        return Ok(());
    };
    if open_under_key(change.sql(), key)? != Some(unit.id) {
        return Ok(());
    }
    let all = known(change.sql())?;
    let before = all.iter().find(|known| known.kept.key == key);
    let from = before.map_or(State::INITIAL, |known| known.state);
    if from.on(Event::SetOnUnit).is_none() {
        return Ok(());
    }
    change.transition(
        subject_of(&all, before),
        from,
        Event::SetOnUnit,
        acting.name(),
        acting.reason(),
        serde_json::to_value(Detail {
            key: key.to_owned(),
            priority,
            unit: Some(unit.id.0),
            set_at: None,
        })?,
        now,
    )?;
    Ok(())
}

fn take_from_open_unit(conn: &Connection, known: &Known) -> Result<Option<UnitId>, Error> {
    let Some(id) = known.unit else {
        return Ok(None);
    };
    if open_under_key(conn, &known.kept.key)? != Some(id) {
        return Ok(None);
    }
    let taken = conn.execute(
        "UPDATE unit SET priority = 0 WHERE id = ?1 AND priority = ?2",
        params![id.0, known.kept.priority],
    )?;
    Ok((taken > 0).then_some(id))
}

fn log_prioritized(id: UnitId, from: i64, to: i64) {
    tracing::info!(
        name: "unit.prioritized",
        machine = unit::State::NAME,
        id = id.0,
        from,
        to,
        "unit.prioritized"
    );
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
    pub fn prioritize(&mut self, id: UnitId, priority: i64, now: Timestamp) -> Result<Unit, Error> {
        self.prioritize_unit(id, NewPriority::Exactly(priority), now)
    }

    pub fn prioritize_unit(
        &mut self,
        id: UnitId,
        new: NewPriority,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        let (before, priority) = set_on_unit(&change, id, new)?;
        remember_on_unit(&mut change, &acting, &before, priority, now)?;
        let stood = UnitStood::read(change.sql(), id)?;
        change.commit()?;
        log_prioritized(id, before.priority, priority);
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
        if let Some(id) = unit_under(change.sql(), key)? {
            drop(change);
            let unit = self.prioritize_unit(id, new, now)?;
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
        change.transition(
            subject_of(&all, before),
            before.map_or(State::INITIAL, |known| known.state),
            Event::Keep,
            acting.name(),
            acting.reason(),
            serde_json::to_value(Detail {
                key: key.to_owned(),
                priority,
                unit: None,
                set_at: None,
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
        if !known(self.store.sql()?)?
            .iter()
            .any(|known| known.closed_since_it_was_set(closed))
        {
            return Ok(Vec::new());
        }
        let mut change = self.begin()?;
        let mut ended = Vec::new();
        let mut taken_from = Vec::new();
        for known in known(change.sql())? {
            if !known.closed_since_it_was_set(closed) {
                continue;
            }
            if let Some(id) = take_from_open_unit(change.sql(), &known)? {
                taken_from.push((id, known.kept.priority));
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
                    unit: known.unit.map(|id| id.0),
                    set_at: Some(known.kept.at),
                })?,
                now,
            )?;
            ended.push(known.kept.key);
        }
        change.commit()?;
        for (id, priority) in taken_from {
            log_prioritized(id, priority, 0);
        }
        Ok(ended)
    }
}
