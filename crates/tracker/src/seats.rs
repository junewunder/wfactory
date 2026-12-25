use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::seat::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use store::Change;

use crate::acting::{Stood, log_owner_action};
use crate::runs::{LeftDown, Run, RunId, Runs, corrupt_count, corrupt_time, open_run};
use crate::{Error, KEEPER_ACTOR, OwnerAction, STACK_LANDER_SEAT};

pub const FIRST_PAUSE: SignedDuration = SignedDuration::from_mins(10);
pub const LONGEST_PAUSE: SignedDuration = SignedDuration::from_hours(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Retrying {
    pub since: Timestamp,
    pub paused: SignedDuration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restart {
    pub asked_at: Timestamp,
    pub by: String,
    pub why: String,
    pub old_process_ends_first: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartId(i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartsAsked {
    pub run: RunId,
    pub after: RestartId,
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
        Event::BuildUnread
        | Event::Outlived
        | Event::Up
        | Event::Restart
        | Event::Start
        | Event::Looked => None,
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
        if matches!(
            found.state,
            State::DownUntilRetry | State::Retrying | State::DownUntilUp
        ) {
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
        None | Some(State::Kept | State::Retrying | State::Restarting | State::Returning) => {
            return Ok(());
        }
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

fn restarts(
    conn: &Connection,
    run: RunId,
    seats: &BTreeMap<u32, Seat>,
) -> Result<BTreeMap<u32, Restart>, Error> {
    let rows: Vec<(i64, i64, String, String)> = conn
        .prepare(
            "SELECT subject, at, actor, note FROM transition
             WHERE id IN (SELECT max(id) FROM transition
                          WHERE machine = ?1 AND event = ?2 AND json_extract(detail, '$.run') = ?3
                          GROUP BY subject)",
        )?
        .query_map(
            params![State::NAME, Event::Restart.to_string(), run.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(seat, at, by, why)| {
            let seat = corrupt_count(run, "seat", seat)?;
            let restart = Restart {
                asked_at: corrupt_time(run, "the time a restart was asked for", at)?,
                by,
                why,
                old_process_ends_first: seats
                    .get(&seat)
                    .is_some_and(|seat| seat.state == State::Restarting),
            };
            Ok((seat, restart))
        })
        .collect()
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
    run.restarts = restarts(conn, id, &seats)?;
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

    pub fn asked_to_restart(&self, seat: u32) -> Option<&Restart> {
        self.restarts
            .get(&seat)
            .filter(|restart| restart.old_process_ends_first)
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

    pub fn restart(
        &mut self,
        run: RunId,
        members: &BTreeMap<u32, String>,
        now: Timestamp,
    ) -> Result<RestartsAsked, Error> {
        let mut change = self.store.change()?;
        if open_run(change.sql())?.is_none_or(|open| open.id != run) {
            return Err(Error::NoOpenRun);
        }
        let after =
            change
                .sql()
                .query_row("SELECT coalesce(max(id), 0) FROM transition", [], |row| {
                    row.get(0).map(RestartId)
                })?;
        for &lane in members.keys() {
            let found = seat(change.sql(), run, lane)?;
            no_longer_down(change.sql(), run, lane)?;
            let moved = Moved {
                event: Event::Restart,
                actor: self.acting.name(),
                note: self.acting.reason(),
                now,
            };
            move_seat(&mut change, run, lane, found, moved)?;
        }
        change.commit()?;
        let names: Vec<&str> = members.values().map(String::as_str).collect();
        log_owner_action(
            self.acting.name(),
            OwnerAction::Restart,
            self.acting.reason(),
            &[],
            &Stood::Restart {
                run,
                names: &names.join(", "),
            },
        );
        Ok(RestartsAsked { run, after })
    }

    pub fn starts_after_a_restart(
        &mut self,
        run: RunId,
        lane: u32,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let moved = Moved {
            event: Event::Start,
            actor: KEEPER_ACTOR,
            note: "its old process is gone, so the keeper starts the new one",
            now,
        };
        self.moved_if_still_in(run, lane, State::Restarting, moved)
    }

    pub fn ran_its_first_look(
        &mut self,
        run: RunId,
        lane: u32,
        actor: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<bool, Error> {
        let returns =
            seat(self.store.sql()?, run, lane)?.is_some_and(|seat| seat.state == State::Returning);
        if !returns {
            return Ok(false);
        }
        let moved = Moved {
            event: Event::Looked,
            actor,
            note: "its new process ran its first look",
            now: stamp(),
        };
        self.moved_if_still_in(run, lane, State::Returning, moved)
    }

    pub fn looked_since(&self, asked: &RestartsAsked, lane: u32) -> Result<bool, Error> {
        Ok(self.store.sql()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM transition
             WHERE machine = ?1 AND subject = ?2 AND event = ?3 AND id > ?4
               AND json_extract(detail, '$.run') = ?5)",
            params![
                State::NAME,
                lane,
                Event::Looked.to_string(),
                asked.after.0,
                asked.run.0
            ],
            |row| row.get(0),
        )?)
    }

    pub fn try_again(&mut self, run: RunId, lane: u32, now: Timestamp) -> Result<bool, Error> {
        let moved = Moved {
            event: Event::Retry,
            actor: KEEPER_ACTOR,
            note: "its pause is over, so the keeper tries it again",
            now,
        };
        self.moved_if_still_in(run, lane, State::DownUntilRetry, moved)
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
        self.moved_if_still_in(run, lane, State::Retrying, moved)
    }

    fn moved_if_still_in(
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
