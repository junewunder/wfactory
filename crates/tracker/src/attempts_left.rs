use std::fmt::Display;
use std::num::NonZeroU32;

use jiff::Timestamp;
use machines::unit::{Event, State, after_handback};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::{Error, OwnerAction, Tracker, Unit, UnitId, counted_attempts, not_counted, timestamp};

pub(crate) const ATTEMPTS: &str = "attempts";

struct Given {
    attempts: u32,
    after_attempt: u32,
    at: Timestamp,
}

fn last_given(conn: &Connection, unit: UnitId) -> Result<Option<Given>, Error> {
    let given: Option<(u32, u32, i64)> = conn
        .query_row(
            "SELECT json_extract(detail, '$.attempts'), json_extract(detail, '$.attempt'), at
             FROM transition
             WHERE machine = 'unit' AND subject = ?1 AND event = 'requeue'
               AND json_extract(detail, '$.attempts') IS NOT NULL
             ORDER BY id DESC LIMIT 1",
            params![unit.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    given
        .map(|(attempts, after_attempt, at)| {
            Ok(Given {
                attempts,
                after_attempt,
                at: timestamp(unit, "transition.at", at)?,
            })
        })
        .transpose()
}

fn counted_since(
    conn: &Connection,
    unit: UnitId,
    given: Option<&Given>,
    attempt: u32,
) -> Result<u32, Error> {
    let all = counted_attempts(conn, unit, attempt)?;
    let before = match given {
        Some(given) => counted_attempts(conn, unit, given.after_attempt)?,
        None => 0,
    };
    Ok(all.saturating_sub(before))
}

pub(crate) fn event_after_attempt(
    conn: &Connection,
    id: UnitId,
    attempt: u32,
    max_attempts: u32,
) -> Result<Event, Error> {
    if not_counted(conn, id, attempt)?.is_some() {
        return Ok(Event::Release);
    }
    let given = last_given(conn, id)?;
    let counted = counted_since(conn, id, given.as_ref(), attempt)?;
    let allowed = given.map_or(max_attempts, |given| given.attempts);
    Ok(after_handback(counted, allowed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CountedSince {
    Added,
    Requeued,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptsLeft {
    pub left: Option<u32>,
    pub allowed: Option<u32>,
    pub counted: u32,
    pub since: Timestamp,
    pub counted_since: CountedSince,
    pub one_is_under_way: bool,
}

impl AttemptsLeft {
    pub fn of(
        conn: &Connection,
        unit: &Unit,
        max_attempts: Option<u32>,
    ) -> Result<Option<AttemptsLeft>, Error> {
        if matches!(unit.state, State::Done | State::Dropped) {
            return Ok(None);
        }
        let given = last_given(conn, unit.id)?;
        let counted = counted_since(conn, unit.id, given.as_ref(), unit.attempt)?;
        let allowed = given.as_ref().map(|given| given.attempts).or(max_attempts);
        let at_least = u32::from(unit.state == State::Queued);
        let (since, counted_since) = match given {
            Some(given) => (given.at, CountedSince::Requeued),
            None => (unit.created_at, CountedSince::Added),
        };
        Ok(Some(AttemptsLeft {
            left: allowed.map(|allowed| allowed.saturating_sub(counted).max(at_least)),
            allowed,
            counted,
            since,
            counted_since,
            one_is_under_way: !matches!(unit.state, State::Queued | State::Stuck | State::Parked),
        }))
    }
}

impl Display for AttemptsLeft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.left {
            Some(left) => write!(f, "{left}")?,
            None => f.write_str("as many as its factory allows, which plain wf does not know")?,
        }
        if self.one_is_under_way {
            f.write_str(" after the one under way")?;
        }
        write!(f, "; {}", self.counted)?;
        if let Some(allowed) = self.allowed {
            write!(f, " of {allowed}")?;
        }
        let since = match self.counted_since {
            CountedSince::Added => "it was added",
            CountedSince::Requeued => "it was requeued with a number of attempts",
        };
        write!(f, " counted since {since} at {}", self.since)
    }
}

impl Tracker<'_> {
    pub fn requeue_with_attempts(
        &mut self,
        id: UnitId,
        attempts: NonZeroU32,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.owner_keeping(
            id,
            (OwnerAction::Requeue, Event::Requeue),
            note,
            now,
            crate::Keeps::Attempts(attempts),
        )
        .map_err(|error| crate::not_requeued(id, error))
    }
}
