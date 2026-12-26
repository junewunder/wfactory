use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use rusqlite::{Connection, named_params, params};

use crate::needs::CLAIMABLE;
use crate::probes::was_ever_answered;
use crate::run_finish::goes_on;
use crate::runs::{corrupt_time, load as load_run, open_run};
use crate::waits::{moving_without_the_owner, wait_of, waiting_taken};
use crate::wishes::kept_for;
use crate::{
    Error, On, Run, RunId, Runs, STACK_LANDER_SEAT, Stands, StopsClaiming, Tracker, Unit, UnitId,
    Waiting, label_params, load,
};

pub const OUT_OF_WORK_AFTER: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    at: Timestamp,
    claimable: BTreeSet<UnitId>,
}

pub(crate) type Looks = BTreeMap<u32, BTreeSet<UnitId>>;

impl Run {
    pub(crate) fn takes(&self, labels: &[String]) -> bool {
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
        self.until_empty
            && self.finish.is_none()
            && self.ended_at.is_none()
            && !self.past_until(now)
    }
}

impl Runs<'_> {
    pub fn begin_look(&self, at: Timestamp) -> Result<Look, Error> {
        Ok(Look {
            at,
            claimable: claimable_at(self.store.sql()?, at)?,
        })
    }

    pub fn found_nothing_to_do(&mut self, run: RunId, seat: u32, look: &Look) -> Result<(), Error> {
        let change = self.store.change()?;
        change.sql().execute(
            "INSERT INTO empty_look (run, seat, at, claimable) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (run, seat) DO UPDATE SET at = excluded.at, claimable = excluded.claimable",
            params![
                run.0,
                seat,
                look.at.as_millisecond(),
                serde_json::to_string(&look.claimable)?
            ],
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
        if run.out_of_work_at.is_none() && !run.finished() {
            return self.any_waiting();
        }
        let conn = self.store.sql()?;
        let (only, not) = label_params(&self.labels);
        let moving = if run.finished() {
            goes_on(conn, run, now)?
        } else {
            going_on(conn, now)?
        };
        Ok(waiting_taken(conn, &only, &not, now)?
            .iter()
            .any(|waiting| moving.contains(&waiting.unit)))
    }
}

pub fn why_it_stops(run: &Run, why: StopsClaiming) -> String {
    match (why, run.out_of_work_at) {
        (StopsClaiming::StopTime, Some(_)) => String::from("its run ran out of work"),
        (StopsClaiming::StopTime, None) if run.finished() => {
            String::from("its run finished what was in flight")
        }
        _ => why.to_string(),
    }
}

fn is_out_of_work(conn: &Connection, run: &Run, now: Timestamp) -> Result<bool, Error> {
    if !run.may_run_out_of_work(now) {
        return Ok(false);
    }
    let looks = looks_that_count(conn, run, now)?;
    Ok(every_lane_looked(run, &looks) && !anything_goes_on(conn, run, &looks, now)?)
}

fn last_change(conn: &Connection, run: &Run) -> Result<Timestamp, Error> {
    let of_a_unit: Option<i64> = conn
        .prepare_cached(
            "SELECT max(at) FROM (SELECT max(at) AS at FROM transition WHERE machine = 'unit'
                              UNION ALL SELECT max(created_at) FROM unit)",
        )?
        .query_row([], |row| row.get(0))?;
    let of_a_unit = of_a_unit
        .map(|at| corrupt_time(run.id, "the time of the last change of a unit", at))
        .transpose()?;
    Ok(of_a_unit.map_or(run.upped_at, |at| at.max(run.upped_at)))
}

pub(crate) fn looks_that_count(
    conn: &Connection,
    run: &Run,
    now: Timestamp,
) -> Result<Looks, Error> {
    let counts_from = last_change(conn, run)?
        .saturating_add(OUT_OF_WORK_AFTER)
        .unwrap_or(Timestamp::MAX);
    let looks: Vec<(u32, String)> = conn
        .prepare_cached(
            "SELECT seat, claimable FROM empty_look WHERE run = ?1 AND at BETWEEN ?2 AND ?3",
        )?
        .query_map(
            params![run.id.0, counts_from.as_millisecond(), now.as_millisecond()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
        .collect::<Result<_, _>>()?;
    looks
        .into_iter()
        .map(|(seat, claimable)| Ok((seat, serde_json::from_str(&claimable)?)))
        .collect()
}

fn every_lane_looked(run: &Run, looks: &Looks) -> bool {
    let lanes = run.lanes_that_take_alike();
    let stack_lander_looks = run.stack_lander && !run.left_down.contains_key(&STACK_LANDER_SEAT);
    !lanes.is_empty()
        && lanes
            .iter()
            .all(|alike| alike.iter().any(|lane| looks.contains_key(lane)))
        && (!stack_lander_looks || looks.contains_key(&STACK_LANDER_SEAT))
}

pub(crate) fn passed_over_by_every_lane(run: &Run, looks: &Looks, unit: &Unit) -> bool {
    run.lanes_that_take_alike()
        .iter()
        .filter(|alike| {
            alike
                .iter()
                .any(|lane| run.labels_of(*lane).takes(&unit.labels))
        })
        .all(|alike| {
            alike.iter().any(|lane| {
                looks
                    .get(lane)
                    .is_some_and(|claimable| claimable.contains(&unit.id))
            })
        })
}

fn claimable_at(conn: &Connection, at: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
    Ok(conn
        .prepare_cached(&format!("SELECT id FROM unit WHERE {CLAIMABLE}"))?
        .query_map(named_params! {":now": at.as_millisecond()}, |row| {
            row.get(0).map(UnitId)
        })?
        .collect::<Result<_, _>>()?)
}

fn waits_on_a_probe_never_answered(conn: &Connection, waiting: &Waiting) -> Result<bool, Error> {
    for thing in &waiting.things {
        if let (On::Probe { name, arg }, Stands::Going { .. }) = (&thing.on, &thing.stands)
            && !was_ever_answered(conn, name, arg)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn going_on(conn: &Connection, now: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
    let mut going = moving_without_the_owner(conn, now)?;
    going.extend(waits_on_new_probes(conn, now)?);
    Ok(going)
}

pub(crate) fn waits_on_new_probes(conn: &Connection, now: Timestamp) -> Result<Vec<UnitId>, Error> {
    let mut found = Vec::new();
    for waiting in waiting_taken(conn, "[]", "[]", now)? {
        if waits_on_a_probe_never_answered(conn, &waiting)? {
            found.push(waiting.unit);
        }
    }
    Ok(found)
}

fn anything_goes_on(
    conn: &Connection,
    run: &Run,
    looks: &Looks,
    now: Timestamp,
) -> Result<bool, Error> {
    let claimable = claimable_at(conn, now)?;
    let mut going = going_on(conn, now)?;
    let to_land_or_to_close: Vec<UnitId> = conn
        .prepare_cached(
            "SELECT id FROM unit WHERE state = 'ready_to_land'
               OR (state = 'queued' AND id IN (SELECT unit FROM draft_close))",
        )?
        .query_map([], |row| row.get(0).map(UnitId))?
        .collect::<Result<_, _>>()?;
    going.extend(to_land_or_to_close);
    for id in going {
        let unit = load(conn, id)?;
        let taken = run.takes(&unit.labels) && kept_for(conn, id)?.is_none();
        let holds_the_run = match unit.state {
            State::Queued => {
                let passed_over =
                    claimable.contains(&id) && passed_over_by_every_lane(run, looks, &unit);
                taken && !passed_over
            }
            State::Waiting => taken || !wait_of(conn, id, now)?.is_some_and(|wait| wait.over),
            _ => true,
        };
        if holds_the_run {
            return Ok(true);
        }
    }
    Ok(false)
}
