use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::seat::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use store::Change;

use crate::runs::{LeftDown, Run, RunId, Runs, corrupt_count, corrupt_time};
use crate::{Error, KEEPER_ACTOR, STACK_LANDER_SEAT};

pub const FIRST_PAUSE: SignedDuration = SignedDuration::from_mins(10);
pub const LONGEST_PAUSE: SignedDuration = SignedDuration::from_hours(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Retrying {
    pub since: Timestamp,
    pub paused: SignedDuration,
}

#[derive(Debug, Clone, Copy)]
struct Seat {
    state: State,
    since: Timestamp,
    paused: Option<SignedDuration>,
}

impl Seat {
    fn next_pause(&self) -> SignedDuration {
        self.paused.map_or(FIRST_PAUSE, |paused| {
            paused.saturating_add(paused).min(LONGEST_PAUSE)
        })
    }
}

type SeatRow = (String, i64, Option<i64>);

fn read_seat(run: RunId, (state, since, paused): SeatRow) -> Result<Seat, Error> {
    Ok(Seat {
        state: state.parse().map_err(|_| Error::CorruptRun {
            id: run,
            column: "the state of a seat",
            value: state.clone(),
        })?,
        since: corrupt_time(run, "the time of a seat's state", since)?,
        paused: paused.map(SignedDuration::from_millis),
    })
}

fn seat(conn: &Connection, run: RunId, seat: u32) -> Result<Option<Seat>, Error> {
    conn.prepare_cached(
        "SELECT to_state, at, json_extract(detail, '$.pause_ms') FROM transition
         WHERE machine = ?1 AND subject = ?2 AND json_extract(detail, '$.run') = ?3
         ORDER BY id DESC LIMIT 1",
    )?
    .query_row(params![State::NAME, seat, run.0], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .optional()?
    .map(|row| read_seat(run, row))
    .transpose()
}

fn seats(conn: &Connection, run: RunId) -> Result<BTreeMap<u32, Seat>, Error> {
    let rows: Vec<(i64, SeatRow)> = conn
        .prepare_cached(
            "SELECT subject, to_state, at, json_extract(detail, '$.pause_ms') FROM transition
             WHERE id IN (SELECT max(id) FROM transition
                          WHERE machine = ?1 AND json_extract(detail, '$.run') = ?2
                          GROUP BY subject)",
        )?
        .query_map(params![State::NAME, run.0], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(subject, row)| Ok((corrupt_count(run, "seat", subject)?, read_seat(run, row)?)))
        .collect()
}

struct Moved<'a> {
    event: Event,
    actor: &'a str,
    note: &'a str,
    now: Timestamp,
}

fn move_seat(
    change: &mut Change<'_>,
    run: RunId,
    lane: u32,
    found: Option<Seat>,
    moved: Moved<'_>,
) -> Result<(), Error> {
    let paused = match moved.event {
        Event::DiedFast => Some(found.map_or(FIRST_PAUSE, |seat| seat.next_pause())),
        Event::Retry => found.and_then(|seat| seat.paused),
        Event::BuildUnread | Event::Outlived | Event::Up => None,
    };
    let pause_ms = paused.map(|paused| i64::try_from(paused.as_millis()).unwrap_or(i64::MAX));
    change.transition(
        i64::from(lane),
        found.map_or(State::INITIAL, |seat| seat.state),
        moved.event,
        moved.actor,
        moved.note,
        serde_json::json!({ "run": run, "pause_ms": pause_ms }),
        moved.now,
    )?;
    Ok(())
}

pub(crate) fn up_brings_back(
    change: &mut Change<'_>,
    run: RunId,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    for (lane, found) in seats(change.sql(), run)? {
        if found.state != State::Kept {
            let moved = Moved {
                event: Event::Up,
                actor,
                note: "up brought it back",
                now,
            };
            move_seat(change, run, lane, Some(found), moved)?;
        }
    }
    change
        .sql()
        .execute("DELETE FROM lane_left_down WHERE run = ?1", params![run.0])?;
    Ok(())
}

fn no_longer_down(conn: &Connection, run: RunId, lane: u32) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM lane_left_down WHERE run = ?1 AND lane = ?2",
        params![run.0, lane],
    )?;
    Ok(())
}

pub(crate) fn merging_brings_back_the_stack_lander(
    change: &mut Change<'_>,
    run: RunId,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let found = seat(change.sql(), run, STACK_LANDER_SEAT)?;
    let event = match found.map(|seat| seat.state) {
        None | Some(State::Kept | State::Retrying) => return Ok(()),
        Some(State::DownUntilRetry) => Event::Retry,
        Some(State::DownUntilUp) => Event::Up,
    };
    no_longer_down(change.sql(), run, STACK_LANDER_SEAT)?;
    let moved = Moved {
        event,
        actor,
        note: "merge-here brought it back",
        now,
    };
    move_seat(change, run, STACK_LANDER_SEAT, found, moved)
}

pub(crate) fn read_into(conn: &Connection, run: &mut Run) -> Result<(), Error> {
    let id = run.id;
    let seats = seats(conn, id)?;
    let downs: Vec<(i64, String, i64)> = conn
        .prepare_cached("SELECT lane, why, at FROM lane_left_down WHERE run = ?1 ORDER BY lane")?
        .query_map(params![id.0], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    for (lane, why, at) in downs {
        let lane = corrupt_count(id, "lane", lane)?;
        let retry_at = seats
            .get(&lane)
            .filter(|seat| seat.state == State::DownUntilRetry)
            .and_then(|seat| seat.since.checked_add(seat.paused?).ok());
        let at = corrupt_time(id, "at", at)?;
        run.left_down.insert(lane, LeftDown { why, at, retry_at });
    }
    run.retrying = seats
        .into_iter()
        .filter(|(_, seat)| seat.state == State::Retrying)
        .map(|(lane, seat)| {
            let retrying = Retrying {
                since: seat.since,
                paused: seat.paused.unwrap_or(FIRST_PAUSE),
            };
            (lane, retrying)
        })
        .collect();
    Ok(())
}

impl Run {
    pub fn next_try(&self, lane: u32, now: Timestamp) -> Option<Timestamp> {
        self.left_down
            .get(&lane)?
            .retry_at
            .filter(|at| !self.past_until(now) && !self.past_until(*at))
    }
}

impl Runs<'_> {
    pub fn leave_down(
        &mut self,
        run: RunId,
        lane: u32,
        why: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<(), Error> {
        self.left_down_by(Event::DiedFast, run, lane, why, stamp)
    }

    pub fn leave_down_until_up(
        &mut self,
        run: RunId,
        lane: u32,
        why: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<(), Error> {
        self.left_down_by(Event::BuildUnread, run, lane, why, stamp)
    }

    fn left_down_by(
        &mut self,
        event: Event,
        run: RunId,
        lane: u32,
        why: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<(), Error> {
        let mut change = self.store.change()?;
        let now = stamp();
        let left = change.sql().execute(
            "INSERT INTO lane_left_down (run, lane, why, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (run, lane) DO NOTHING",
            params![run.0, lane, why, now.as_millisecond()],
        )? == 1;
        if !left {
            return Ok(());
        }
        let found = seat(change.sql(), run, lane)?;
        let moved = Moved {
            event,
            actor: KEEPER_ACTOR,
            note: why,
            now,
        };
        move_seat(&mut change, run, lane, found, moved)?;
        change.commit()?;
        tracing::warn!(name: "run.lane_left_down", run = run.0, lane, why, "run.lane_left_down");
        Ok(())
    }

    pub fn try_again(&mut self, run: RunId, lane: u32, now: Timestamp) -> Result<bool, Error> {
        let moved = Moved {
            event: Event::Retry,
            actor: KEEPER_ACTOR,
            note: "its pause is over, so the keeper tries it again",
            now,
        };
        self.moved_unless_up_came_first(run, lane, State::DownUntilRetry, moved)
    }

    pub fn outlived_its_retry(
        &mut self,
        run: RunId,
        lane: u32,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let moved = Moved {
            event: Event::Outlived,
            actor: KEEPER_ACTOR,
            note: "it no longer dies fast, so its next pause is the first again",
            now,
        };
        self.moved_unless_up_came_first(run, lane, State::Retrying, moved)
    }

    fn moved_unless_up_came_first(
        &mut self,
        run: RunId,
        lane: u32,
        from: State,
        moved: Moved<'_>,
    ) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let found = seat(change.sql(), run, lane)?.filter(|seat| seat.state == from);
        if found.is_none() {
            return Ok(false);
        }
        no_longer_down(change.sql(), run, lane)?;
        move_seat(&mut change, run, lane, found, moved)?;
        change.commit()?;
        Ok(true)
    }
}
