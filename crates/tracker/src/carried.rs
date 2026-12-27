use jiff::Timestamp;
use machines::unit::{Event, State, is_held};
use rusqlite::{Connection, OptionalExtension, params};
use store::Change;

use crate::acting::{Stood, log_owner_action};
use crate::{
    Acting, Cause, Error, FencePullRequest, Hold, Keeps, OwnerAction, PULL_REQUEST_LANDED_STEP,
    PULL_REQUEST_STEP, Run, RunId, TRACKER_ACTOR, Transition, Unit, UnitId, apply, load, runs,
};

pub const LANDING_PUSH_STEP: &str = "push";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settles {
    Landed { commit: String },
    Resumes,
    NeedsTheOwner,
    SetAside,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarriedUnit {
    pub unit: Unit,
    pub branch: String,
    pub may_have_landed_as: Vec<String>,
    pub asked_github: bool,
    pub pull_requests: Vec<u64>,
    pub first_claimed_at: Option<Timestamp>,
    pub owner_sent_back_at: Option<Timestamp>,
}

pub fn recorded_pull_requests(conn: &Connection, id: UnitId) -> Result<Vec<u64>, Error> {
    let opened: Vec<Option<u32>> = conn
        .prepare_cached(
            "SELECT json_extract(result, '$.number') FROM effect
             WHERE unit = ?1 AND kind = ?2 AND result IS NOT NULL",
        )?
        .query_map(params![id.0, PULL_REQUEST_STEP], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let fenced = crate::fence_of(conn, id)?.and_then(|fence| fence.pull_request);
    Ok(fenced
        .map(|pull| pull.number)
        .into_iter()
        .chain(opened.into_iter().flatten().map(u64::from))
        .collect())
}

pub fn last_pull_request(conn: &Connection, id: UnitId) -> Result<Option<FencePullRequest>, Error> {
    if let Some(fenced) = crate::fence_of(conn, id)?.and_then(|fence| fence.pull_request) {
        return Ok(Some(fenced));
    }
    let opened: Option<(u32, String)> = conn
        .query_row(
            "SELECT json_extract(result, '$.number'), json_extract(result, '$.url') FROM effect
             WHERE unit = ?1 AND kind = ?2
               AND json_extract(result, '$.number') IS NOT NULL
               AND json_extract(result, '$.url') IS NOT NULL
             ORDER BY id DESC LIMIT 1",
            params![id.0, PULL_REQUEST_STEP],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(opened.map(|(number, url)| FencePullRequest {
        number: u64::from(number),
        url,
    }))
}

pub(crate) fn last_sent_back_by_a_person(moves: &[Transition]) -> Option<Timestamp> {
    moves
        .iter()
        .rev()
        .find(|moved| {
            matches!(moved.event, Event::Requeue | Event::Unpark)
                && !crate::acting::is_part_of_wf(&moved.actor)
        })
        .map(|moved| moved.at)
}

pub fn carried_unit(conn: &Connection, id: UnitId) -> Result<CarriedUnit, Error> {
    let unit = load(conn, id)?;
    let mut commits: Vec<String> = conn
        .prepare_cached(
            "SELECT landed FROM candidate WHERE unit = ?1 AND landed IS NOT NULL ORDER BY id DESC",
        )?
        .query_map([id.0], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let pushed: Vec<Option<String>> = conn
        .prepare_cached(
            "SELECT json_extract(input, '$.commit') FROM effect
             WHERE unit = ?1 AND kind IN (?2, ?3) ORDER BY id DESC",
        )?
        .query_map(
            params![id.0, LANDING_PUSH_STEP, PULL_REQUEST_LANDED_STEP],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    commits.extend(pushed.into_iter().flatten());
    let asked_github = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM fence WHERE unit = ?1)
             OR EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND kind = ?2)",
        params![id.0, PULL_REQUEST_STEP],
        |row| row.get(0),
    )?;
    let moves = crate::transitions_of(conn, id)?;
    let first_claimed_at = moves
        .iter()
        .find(|moved| moved.event == Event::Claim)
        .map(|moved| moved.at);
    let owner_sent_back_at = last_sent_back_by_a_person(&moves);
    Ok(CarriedUnit {
        pull_requests: recorded_pull_requests(conn, id)?,
        first_claimed_at,
        owner_sent_back_at,
        branch: crate::branch_of(conn, id)?,
        may_have_landed_as: commits,
        asked_github,
        unit,
    })
}

fn way(from: State, to: &Settles) -> &'static [Event] {
    use Event as E;
    match (to, from) {
        (_, State::Done | State::Dropped) => &[],
        (Settles::Landed { .. }, State::Queued) => &[E::Claim, E::Finish],
        (
            Settles::Landed { .. },
            State::Claimed | State::Parking | State::Dropping | State::Requeueing,
        ) => &[E::Finish],
        (Settles::Landed { .. }, State::Waiting) => &[E::Resume, E::Finish],
        (Settles::Landed { .. }, State::ReadyToLand) => &[E::Take, E::Land],
        (Settles::Landed { .. }, State::Landing | State::Recalling) => &[E::Land],
        (Settles::Landed { .. }, State::Stuck) => &[E::Requeue, E::Claim, E::Finish],
        (Settles::Landed { .. }, State::Parked) => &[E::Unpark, E::Claim, E::Finish],
        (_, State::Parked | State::Stuck) => &[],
        (_, State::Recalling | State::Parking | State::Dropping) => &[E::Stop],
        (Settles::Resumes, State::Queued) => &[],
        (Settles::Resumes, State::Requeueing) => &[E::Stop],
        (Settles::SetAside, State::Requeueing) => &[E::Park, E::Stop],
        (Settles::NeedsTheOwner, State::Requeueing) => &[E::Stop, E::Claim, E::Escalate],
        (Settles::Resumes, State::Claimed) => &[E::Release],
        (Settles::Resumes, State::Waiting) => &[E::Resume, E::Release],
        (Settles::Resumes, State::ReadyToLand) => &[E::Park, E::Unpark],
        (Settles::Resumes, State::Landing) => &[E::PutBack, E::Park, E::Unpark],
        (Settles::SetAside, State::Queued | State::ReadyToLand) => &[E::Park],
        (Settles::SetAside, State::Claimed) => &[E::Release, E::Park],
        (Settles::SetAside, State::Waiting) => &[E::Resume, E::Release, E::Park],
        (Settles::SetAside, State::Landing) => &[E::PutBack, E::Park],
        (Settles::NeedsTheOwner, State::Queued) => &[E::Claim, E::Escalate],
        (Settles::NeedsTheOwner, State::Claimed | State::Landing) => &[E::Escalate],
        (Settles::NeedsTheOwner, State::Waiting) => &[E::Resume, E::Escalate],
        (Settles::NeedsTheOwner, State::ReadyToLand) => &[E::Take, E::Escalate],
    }
}

pub fn becomes(from: State, to: &Settles) -> Result<State, Error> {
    way(from, to)
        .iter()
        .try_fold(from, |state, event| machines::step(state, *event))
        .map_err(Error::Illegal)
}

pub fn settle_carried(
    change: &mut Change<'_>,
    id: UnitId,
    to: &Settles,
    note: &str,
    now: Timestamp,
) -> Result<Unit, Error> {
    let mut unit = load(change.sql(), id)?;
    let candidate = unit.candidate;
    let stood = unit.state;
    if (is_held(stood) || stood == State::Waiting)
        && matches!(to, Settles::Resumes | Settles::SetAside)
    {
        runs::mark_not_counted(change.sql(), id, unit.attempt, note, None, now)?;
        runs::log_not_counted(id, unit.attempt, note);
    }
    if *to == Settles::SetAside {
        let forgotten = crate::fences::forget_fence_pull_request(change.sql(), id)?;
        crate::fences::log_forgotten(id, unit.attempt, forgotten.as_ref());
    }
    for event in way(stood, to) {
        let keeps = match event {
            Event::Claim | Event::Resume => Keeps::Lease(Hold {
                holder: TRACKER_ACTOR.to_owned(),
                until: now,
            }),
            Event::Escalate => Keeps::Cause(Cause::NeedsOperator),
            _ => Keeps::Nothing,
        };
        unit = apply(change, id, *event, TRACKER_ACTOR, note, now, keeps)?;
    }
    if let (Settles::Landed { commit }, Some(candidate)) = (to, candidate) {
        change.sql().execute(
            "UPDATE candidate SET landed = ?1 WHERE id = ?2",
            params![commit, candidate.0],
        )?;
    }
    if unit.state == State::Queued {
        change.sql().execute(
            "INSERT OR IGNORE INTO need (unit, on_question)
             SELECT asked_by_unit, id FROM question WHERE asked_by_unit = ?1 AND resolved_at IS NULL",
            [id.0],
        )?;
    }
    Ok(unit)
}

pub fn live_job_tags(conn: &Connection) -> Result<Vec<(String, String)>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT name, tag FROM job WHERE ended_at IS NULL AND tag IS NOT NULL ORDER BY id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

pub fn state_in_the_kept_store(conn: &Connection, id: UnitId) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row("SELECT state FROM kept.unit WHERE id = ?1", [id.0], |row| {
            row.get(0)
        })
        .optional()?)
}

pub fn bring_back_seats(
    change: &mut Change<'_>,
    run: RunId,
    acting: &Acting,
    now: Timestamp,
) -> Result<(), Error> {
    crate::run_move::call_off_in_any_schema(change, run, acting.name(), now)?;
    crate::seats::up_brings_back(change, run, acting.name(), now)
}

pub fn log_moved_back(acting: &Acting, from: &Run, to: &os::Build) {
    tracing::info!(
        name: "run.moved_back",
        run = from.id.0,
        build = %to,
        from = from.build.as_ref().map(|from| from.build.to_string()),
        actor = acting.name(),
        reason = acting.reason(),
        "run.moved_back"
    );
    log_owner_action(
        acting.name(),
        OwnerAction::MoveBack,
        acting.reason(),
        &[],
        &Stood::Run {
            before: Some(from),
            after: from,
        },
    );
}

#[cfg(test)]
mod tests {
    use machines::Machine;
    use machines::unit::State;
    use strum::IntoEnumIterator;

    use super::{Settles, becomes};

    #[test]
    fn every_unit_settles_by_moves_the_machine_allows_and_none_is_left_in_flight() {
        let landed = Settles::Landed {
            commit: String::from("c"),
        };
        for state in State::iter() {
            let ends = becomes(state, &landed).unwrap();
            assert!(ends == State::Done || state == State::Dropped, "{state}");
            let at_rest = |state: State| {
                matches!(state, State::Queued | State::Stuck | State::Parked) || state.is_final()
            };
            assert!(
                at_rest(becomes(state, &Settles::Resumes).unwrap()),
                "{state}"
            );
            for to in [Settles::NeedsTheOwner, Settles::SetAside] {
                let handed = becomes(state, &to).unwrap();
                assert!(at_rest(handed) && handed != State::Queued, "{state} {to:?}");
            }
        }
    }
}
