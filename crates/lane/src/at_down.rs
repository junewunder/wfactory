use std::collections::BTreeMap;

use jiff::Timestamp;
use jobs::Job;
use machines::unit::State;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::{LANDER_SEAT, On, Run, ScopeSeats, Tracker, Unit, UnitId, Waiting};

use crate::Error;
use crate::in_flight_sessions::session_jobs_as_recorded;
use crate::preview::state_as_text;
use crate::scope::Scopes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitAtDown {
    pub unit: UnitId,
    pub title: String,
    #[serde(serialize_with = "state_as_text")]
    pub state: State,
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(flatten)]
    pub at_down: AtDown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "at_down", rename_all = "snake_case")]
pub enum AtDown {
    SessionStops {
        session_since: Timestamp,
        stops_at: Timestamp,
    },
    SessionIsStopping {
        session_since: Timestamp,
    },
    WorkStops {
        stops_at: Timestamp,
    },
    NotOfTheRun,
    LandsUntil {
        until: Timestamp,
    },
    LandingLeft {
        lander_down: Option<String>,
    },
    WaitsUntil {
        until: Timestamp,
        on: Vec<String>,
    },
    LeftWaiting {
        on: Vec<String>,
    },
}

pub fn units_at_down(
    store: &mut Store,
    scopes: Option<&Scopes>,
    downed: &Run,
    now: Timestamp,
) -> Result<Vec<UnitAtDown>, Error> {
    let ends = downed.grace_ends().unwrap_or(now).max(now);
    let sessions = session_jobs_as_recorded(store)?;
    let mut units = Tracker::new(store).held()?;
    for state in [
        State::ReadyToLand,
        State::Landing,
        State::Recalling,
        State::Waiting,
    ] {
        units.extend(Tracker::new(store).list(Some(state))?);
    }
    units.sort_by_key(|unit| unit.id);
    let mut listed = Vec::new();
    for unit in units {
        let at_down = match unit.state {
            State::ReadyToLand | State::Landing | State::Recalling => {
                let seat = lander_seat_of(store, scopes, &unit)?;
                landing_at_down(downed, seat, (now, ends))
            }
            State::Waiting => {
                let waiting = Tracker::new(store).wait_of(unit.id, now)?;
                wait_at_down(downed, &unit, waiting.as_ref(), (now, ends))
            }
            _ => held_at_down(&unit, &sessions, ends),
        };
        listed.push(UnitAtDown {
            unit: unit.id,
            title: unit.title,
            state: unit.state,
            attempt: unit.attempt,
            holder: unit.holder,
            at_down,
        });
    }
    Ok(listed)
}

fn held_at_down(
    unit: &Unit,
    sessions: &BTreeMap<(UnitId, u32), Job>,
    stops_at: Timestamp,
) -> AtDown {
    let lane = unit.holder.as_deref().and_then(tracker::lane_of_holder);
    if lane.is_none() {
        return AtDown::NotOfTheRun;
    }
    match sessions.get(&(unit.id, unit.attempt)) {
        None => AtDown::WorkStops { stops_at },
        Some(job) if job.state == machines::job::State::Stopping => AtDown::SessionIsStopping {
            session_since: job.launched_at,
        },
        Some(job) => AtDown::SessionStops {
            session_since: job.launched_at,
            stops_at,
        },
    }
}

fn lander_seat_of(
    store: &mut Store,
    scopes: Option<&Scopes>,
    unit: &Unit,
) -> Result<Option<u32>, Error> {
    let Some(scopes) = scopes else {
        return Ok(Some(LANDER_SEAT));
    };
    let scope: Option<String> = store
        .sql()?
        .query_row(
            "SELECT scope FROM candidate WHERE id = ?1",
            params![unit.candidate.map(|candidate| candidate.0)],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    match scope.filter(|scope| scopes.named(scope).is_some()) {
        Some(scope) => Ok(ScopeSeats::new(store).seat_in(&scope)?),
        None => Ok(Some(LANDER_SEAT)),
    }
}

fn landing_at_down(
    downed: &Run,
    lander_seat: Option<u32>,
    (now, until): (Timestamp, Timestamp),
) -> AtDown {
    let lander_down = lander_seat.and_then(|seat| downed.left_down.get(&seat));
    if until <= now || lander_down.is_some() {
        return AtDown::LandingLeft {
            lander_down: lander_down.map(|down| down.why.clone()),
        };
    }
    AtDown::LandsUntil { until }
}

fn wait_at_down(
    downed: &Run,
    unit: &Unit,
    waiting: Option<&Waiting>,
    (now, until): (Timestamp, Timestamp),
) -> AtDown {
    let on = waiting
        .iter()
        .flat_map(|waiting| &waiting.things)
        .map(tracker::Standing::for_the_operator)
        .collect();
    let a_lane_takes_it = downed.wanted_lanes().any(|lane| {
        !downed.left_down.contains_key(&lane) && downed.labels_of(lane).takes(&unit.labels)
    });
    if until <= now || !a_lane_takes_it || waiting.is_some_and(|waiting| outlasts(waiting, until)) {
        AtDown::LeftWaiting { on }
    } else {
        AtDown::WaitsUntil { until, on }
    }
}

fn outlasts(waiting: &Waiting, until: Timestamp) -> bool {
    !waiting.over
        && !waiting.things.is_empty()
        && waiting.give_up_at.is_none_or(|at| at >= until)
        && waiting
            .things
            .iter()
            .all(|thing| matches!(thing.on, On::Time(at) if at >= until))
}
