use std::collections::BTreeSet;

use jiff::Timestamp;
use machines::Machine;
use machines::run_finish::{Event, State};
use machines::unit::State as UnitState;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;
use store::Change;

use crate::acting::OwnerAction;
use crate::needs::{CLAIMABLE, OPEN_TO_LANES};
use crate::out_of_work::{looks_that_count, passed_over_by_every_lane, waits_on_new_probes};
use crate::runs::{load as load_run, open_run};
use crate::waits::{awaited_by_work_in_flight, moving_leaving_out, wait_of};
use crate::{Error, Run, RunId, Runs, Standing, Tracker, Unit, UnitId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunFinish {
    pub since: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
}

impl RunFinish {
    fn state(&self) -> State {
        match self.finished_at {
            Some(_) => State::Finished,
            None => State::Finishing,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InFlight {
    pub unit: UnitId,
    pub title: String,
    pub state: String,
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ToFinish {
    pub waits_for: Vec<InFlight>,
    pub left_waiting: Vec<InFlight>,
}

fn state_of(run: &Run) -> State {
    run.finish.as_ref().map_or(State::INITIAL, RunFinish::state)
}

impl Run {
    pub fn asked_to_finish(&self, by: Option<Timestamp>, now: Timestamp) -> Result<Run, Error> {
        if let Some(until) = self.until.filter(|until| *until <= now) {
            return Err(Error::AlreadyStopping {
                run: self.id,
                until,
            });
        }
        let since = self.finish.as_ref().map_or(now, |finish| finish.since);
        Ok(Run {
            finish: Some(RunFinish {
                since: since.max(self.started_at),
                by,
                finished_at: None,
            }),
            ..self.clone()
        })
    }

    pub fn finishing(&self, now: Timestamp) -> Option<&RunFinish> {
        self.finish.as_ref().filter(|finish| {
            finish.finished_at.is_none() && self.ended_at.is_none() && !self.past_until(now)
        })
    }

    pub fn finished(&self) -> bool {
        state_of(self) == State::Finished
    }

    pub fn finish_is_cut_off_at(&self) -> Option<Timestamp> {
        let by = self.finish.as_ref()?.by;
        [by, self.until].into_iter().flatten().min()
    }
}

pub(crate) fn call_off(
    change: &mut Change<'_>,
    run: &Run,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    if run.finish.is_none() {
        return Ok(());
    }
    change.transition(
        run.id.0,
        state_of(run),
        Event::CallOff,
        actor,
        "",
        json!({}),
        now,
    )?;
    forget(change.sql(), run.id)
}

fn forget(conn: &Connection, run: RunId) -> Result<(), Error> {
    conn.execute(
        "UPDATE run SET finishing_since = NULL, finish_by = NULL, finished_at = NULL WHERE id = ?1",
        [run.0],
    )?;
    Ok(())
}

impl Runs<'_> {
    pub fn finish(&mut self, by: Option<Timestamp>, now: Timestamp) -> Result<Run, Error> {
        let mut change = self.store.change()?;
        let before = open_run(change.sql())?.ok_or(Error::NoOpenRun)?;
        let asked = before.asked_to_finish(by, now)?;
        change.transition(
            before.id.0,
            state_of(&before),
            Event::Ask,
            self.acting.name(),
            self.acting.reason(),
            json!({ "by": by.map(|by| by.to_string()) }),
            now,
        )?;
        change.sql().execute(
            "UPDATE run SET finishing_since = ?2, finish_by = ?3 WHERE id = ?1",
            params![
                before.id.0,
                asked.finish.map(|finish| finish.since.as_millisecond()),
                by.map(Timestamp::as_millisecond)
            ],
        )?;
        let run = load_run(change.sql(), before.id)?.ok_or(Error::NoSuchRun(before.id))?;
        change.commit()?;
        self.log(OwnerAction::Down, &[], Some(&before), &run);
        Ok(run)
    }

    pub fn finish_when_due(
        &mut self,
        seen: &Run,
        stamp: impl Fn() -> Timestamp,
    ) -> Result<Option<Run>, Error> {
        if how_it_ends(self.store.sql()?, seen, stamp())?.is_none() {
            return Ok(None);
        }
        let mut change = self.store.change()?;
        let now = stamp();
        let Some(open) = open_run(change.sql())?.filter(|open| open.id == seen.id) else {
            return Ok(None);
        };
        let Some((event, until)) = how_it_ends(change.sql(), &open, now)? else {
            return Ok(None);
        };
        change.transition(
            open.id.0,
            state_of(&open),
            event,
            crate::KEEPER_ACTOR,
            "",
            json!({ "until": until.to_string() }),
            now,
        )?;
        if event == Event::NothingInFlight {
            change.sql().execute(
                "UPDATE run SET until = ?2, finished_at = ?2 WHERE id = ?1",
                params![open.id.0, until.as_millisecond()],
            )?;
        } else {
            forget(change.sql(), open.id)?;
            change.sql().execute(
                "UPDATE run SET until = ?2 WHERE id = ?1",
                params![open.id.0, until.as_millisecond()],
            )?;
        }
        let run = load_run(change.sql(), open.id)?.ok_or(Error::NoSuchRun(open.id))?;
        change.commit()?;
        Ok(Some(run))
    }

    pub fn to_finish(&self, run: &Run, now: Timestamp) -> Result<ToFinish, Error> {
        to_finish(self.store.sql()?, run, now)
    }
}

impl Tracker<'_> {
    pub fn claimable_to_finish(&self, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
        let mut claimable = self.queued_and_started_before(now)?;
        claimable.extend(self.queued_for_work_in_flight(now)?);
        Ok(claimable)
    }
}

fn how_it_ends(
    conn: &Connection,
    run: &Run,
    now: Timestamp,
) -> Result<Option<(Event, Timestamp)>, Error> {
    if run.ended_at.is_some() || state_of(run) != State::Finishing {
        return Ok(None);
    }
    if let Some(at) = run.finish_is_cut_off_at().filter(|at| *at <= now) {
        return Ok(Some((Event::TimeIsUp, at)));
    }
    let going = goes_on(conn, run, now)?;
    Ok(going.is_empty().then_some((Event::NothingInFlight, now)))
}

fn units_in(conn: &Connection, condition: &str) -> Result<Vec<Unit>, Error> {
    let ids: Vec<UnitId> = conn
        .prepare_cached(&format!(
            "SELECT id FROM unit WHERE {condition} ORDER BY id"
        ))?
        .query_map([], |row| row.get(0).map(UnitId))?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| crate::load(conn, id)).collect()
}

fn never_ends_in(conn: &Connection, run: &Run, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
    let looks = looks_that_count(conn, run, now)?;
    let awaited = awaited_by_work_in_flight(conn)?;
    let claimable: BTreeSet<UnitId> = conn
        .prepare_cached(&format!("SELECT id FROM unit WHERE {CLAIMABLE}"))?
        .query_map(
            rusqlite::named_params! {":now": now.as_millisecond()},
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?;
    let kept_from_lanes: BTreeSet<UnitId> = units_in(
        conn,
        &format!("state IN ('queued', 'waiting') AND NOT {OPEN_TO_LANES}"),
    )?
    .into_iter()
    .map(|unit| unit.id)
    .collect();
    Ok(units_in(conn, "state IN ('queued', 'waiting')")?
        .into_iter()
        .filter(|unit| {
            let never_claimed = unit.state == UnitState::Queued
                && (run.finished()
                    || (unit.attempt == 0 && !awaited.contains(&unit.id))
                    || (claimable.contains(&unit.id)
                        && passed_over_by_every_lane(run, &looks, unit)));
            never_claimed || !run.takes(&unit.labels) || kept_from_lanes.contains(&unit.id)
        })
        .map(|unit| unit.id)
        .collect())
}

pub(crate) fn goes_on(
    conn: &Connection,
    run: &Run,
    now: Timestamp,
) -> Result<BTreeSet<UnitId>, Error> {
    let left_out = never_ends_in(conn, run, now)?;
    let mut going = moving_leaving_out(conn, now, &left_out)?;
    going.extend(waits_on_new_probes(conn, now)?);
    going.extend(
        units_in(
            conn,
            "state = 'ready_to_land' OR (state = 'queued' AND id IN (SELECT unit FROM draft_close))",
        )?
        .into_iter()
        .map(|unit| unit.id),
    );
    going.retain(|unit| !left_out.contains(unit));
    Ok(going)
}

fn to_finish(conn: &Connection, run: &Run, now: Timestamp) -> Result<ToFinish, Error> {
    let going = goes_on(conn, run, now)?;
    let mut found = ToFinish::default();
    for unit in units_in(conn, "state NOT IN ('done', 'dropped')")? {
        let goes_on = going.contains(&unit.id);
        if !goes_on && unit.state != UnitState::Waiting {
            continue;
        }
        let waiting = match unit.state {
            UnitState::Waiting => wait_of(conn, unit.id, now)?,
            _ => None,
        };
        let shown = InFlight {
            unit: unit.id,
            title: unit.title,
            state: unit.state.to_string(),
            attempt: unit.attempt,
            holder: unit.holder,
            on: waiting
                .iter()
                .flat_map(|waiting| &waiting.things)
                .map(Standing::for_the_operator)
                .collect(),
        };
        if goes_on {
            found.waits_for.push(shown);
        } else {
            found.left_waiting.push(shown);
        }
    }
    Ok(found)
}
