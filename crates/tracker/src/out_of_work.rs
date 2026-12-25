use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use rusqlite::{Connection, named_params, params};

use crate::needs::CLAIMABLE;
use crate::runs::{corrupt_time, load as load_run, open_run};
use crate::waits::{moving_without_the_owner, wait_of, waiting_taken};
use crate::{
    Error, Run, RunId, Runs, STACK_LANDER_SEAT, StopsClaiming, Tracker, UnitId, label_params, load,
};

pub const OUT_OF_WORK_AFTER: SignedDuration = SignedDuration::from_mins(5);

impl Run {
    fn takes(&self, labels: &[String]) -> bool {
        self.wanted_lanes()
            .any(|lane| self.labels_of(lane).takes(labels))
    }

    fn lanes_that_take_alike(&self) -> Vec<Vec<u32>> {
        let mut alike: BTreeMap<(Option<&str>, Vec<String>), Vec<u32>> = BTreeMap::new();
        for lane in self.wanted_lanes() {
            alike
                .entry((self.kind_of(lane), self.labels_of(lane).only))
                .or_default()
                .push(lane);
        }
        alike.into_values().collect()
    }

    fn may_run_out_of_work(&self, now: Timestamp) -> bool {
        self.until_empty && self.ended_at.is_none() && !self.past_until(now)
    }
}

impl Runs<'_> {
    pub fn found_nothing_to_do(
        &mut self,
        run: RunId,
        seat: u32,
        looked_at: Timestamp,
    ) -> Result<(), Error> {
        let change = self.store.change()?;
        change.sql().execute(
            "INSERT INTO empty_look (run, seat, at) VALUES (?1, ?2, ?3)
             ON CONFLICT (run, seat) DO UPDATE SET at = excluded.at",
            params![run.0, seat, looked_at.as_millisecond()],
        )?;
        change.commit()?;
        Ok(())
    }

    pub fn end_once_out_of_work(
        &mut self,
        seen: &Run,
        stamp: impl Fn() -> Timestamp,
    ) -> Result<Option<Run>, Error> {
        if !is_out_of_work(self.store.sql()?, seen, stamp())? {
            return Ok(None);
        }
        let change = self.store.change()?;
        let now = stamp();
        let Some(open) = open_run(change.sql())?.filter(|open| open.id == seen.id) else {
            return Ok(None);
        };
        if !is_out_of_work(change.sql(), &open, now)? {
            return Ok(None);
        }
        change.sql().execute(
            "UPDATE run SET until = ?2, out_of_work_at = ?2 WHERE id = ?1",
            params![open.id.0, now.as_millisecond()],
        )?;
        let run = load_run(change.sql(), open.id)?.ok_or(Error::NoSuchRun(open.id))?;
        change.commit()?;
        tracing::info!(
            name: "run.out_of_work",
            run = run.id.0,
            until_before = open.until.map(|until| until.to_string()),
            "run.out_of_work"
        );
        Ok(Some(run))
    }
}

impl Tracker<'_> {
    pub fn any_waiting_to_finish(&self, run: &Run, now: Timestamp) -> Result<bool, Error> {
        if run.out_of_work_at.is_none() {
            return self.any_waiting();
        }
        let conn = self.store.sql()?;
        let (only, not) = label_params(&self.labels);
        let moving = moving_without_the_owner(conn, now)?;
        Ok(waiting_taken(conn, &only, &not, now)?
            .iter()
            .any(|waiting| moving.contains(&waiting.unit)))
    }
}

pub fn why_it_stops(run: &Run, why: StopsClaiming) -> String {
    match (why, run.out_of_work_at) {
        (StopsClaiming::StopTime, Some(_)) => String::from("its run ran out of work"),
        _ => why.to_string(),
    }
}

fn is_out_of_work(conn: &Connection, run: &Run, now: Timestamp) -> Result<bool, Error> {
    Ok(run.may_run_out_of_work(now)
        && every_look_found_nothing(conn, run, now)?
        && !anything_goes_on(conn, run, now)?)
}

fn last_change(conn: &Connection, run: &Run) -> Result<Timestamp, Error> {
    let of_a_unit: Option<i64> = conn.query_row(
        "SELECT max(at) FROM (SELECT max(at) AS at FROM transition WHERE machine = 'unit'
                              UNION ALL SELECT max(created_at) FROM unit)",
        [],
        |row| row.get(0),
    )?;
    let of_a_unit = of_a_unit
        .map(|at| corrupt_time(run.id, "the time of the last change of a unit", at))
        .transpose()?;
    Ok(of_a_unit.map_or(run.upped_at, |at| at.max(run.upped_at)))
}

fn every_look_found_nothing(conn: &Connection, run: &Run, now: Timestamp) -> Result<bool, Error> {
    let counts_from = last_change(conn, run)?
        .saturating_add(OUT_OF_WORK_AFTER)
        .unwrap_or(Timestamp::MAX);
    let looked: BTreeSet<u32> = conn
        .prepare("SELECT seat FROM empty_look WHERE run = ?1 AND at BETWEEN ?2 AND ?3")?
        .query_map(
            params![run.id.0, counts_from.as_millisecond(), now.as_millisecond()],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    let lanes = run.lanes_that_take_alike();
    let stack_lander_looks = run.stack_lander && !run.left_down.contains_key(&STACK_LANDER_SEAT);
    Ok(!lanes.is_empty()
        && lanes
            .iter()
            .all(|alike| alike.iter().any(|lane| looked.contains(lane)))
        && (!stack_lander_looks || looked.contains(&STACK_LANDER_SEAT)))
}

fn anything_goes_on(conn: &Connection, run: &Run, now: Timestamp) -> Result<bool, Error> {
    let ids =
        |sql: &str, params: &[(&str, &dyn rusqlite::ToSql)]| -> Result<BTreeSet<UnitId>, Error> {
            Ok(conn
                .prepare(sql)?
                .query_map(params, |row| row.get(0).map(UnitId))?
                .collect::<Result<_, _>>()?)
        };
    let a_lane_would_claim = ids(
        &format!("SELECT id FROM unit WHERE {CLAIMABLE}"),
        named_params! {":now": now.as_millisecond()},
    )?;
    let mut going = moving_without_the_owner(conn, now)?;
    going.extend(ids(
        "SELECT id FROM unit WHERE state = 'queued' AND id IN (SELECT unit FROM draft_close)",
        &[],
    )?);
    for id in going {
        let unit = load(conn, id)?;
        let taken = run.takes(&unit.labels);
        let holds_the_run = match unit.state {
            State::Queued => taken && !a_lane_would_claim.contains(&id),
            State::Waiting => taken || !wait_of(conn, id, now)?.is_some_and(|wait| wait.over),
            _ => true,
        };
        if holds_the_run {
            return Ok(true);
        }
    }
    Ok(false)
}
