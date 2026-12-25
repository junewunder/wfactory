use jiff::Timestamp;
use machines::Machine;
use machines::run_move::{Event, State};
use machines::unit::{Event as UnitEvent, State as UnitState};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;
use store::Change;

use crate::runs::open_run;
use crate::{Error, Run, RunId, Runs, UnitId, Wait};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunMove {
    pub to: os::Build,
    pub since: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayedUpTo(i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Onto {
    pub build: os::Build,
    pub replayed: Option<ReplayedUpTo>,
}

impl ReplayedUpTo {
    pub fn now(conn: &Connection) -> Result<ReplayedUpTo, Error> {
        Ok(ReplayedUpTo(conn.query_row(
            "SELECT coalesce(max(id), 0) FROM transition",
            [],
            |row| row.get(0),
        )?))
    }

    pub fn refuse_what_was_taken_since(self, conn: &Connection) -> Result<(), Error> {
        let taken: Option<i64> = conn
            .query_row(
                "SELECT subject FROM transition
                 WHERE id > ?1 AND machine = ?2 AND event IN (?3, ?4, ?5) ORDER BY id LIMIT 1",
                params![
                    self.0,
                    UnitState::NAME,
                    UnitEvent::Claim.to_string(),
                    UnitEvent::Resume.to_string(),
                    UnitEvent::Take.to_string()
                ],
                |row| row.get(0),
            )
            .optional()?;
        match taken {
            Some(unit) => Err(Error::TakenSinceTheReplay { unit: UnitId(unit) }),
            None => Ok(()),
        }
    }
}

impl Run {
    pub fn leaves_behind(&self, build: &os::Build) -> Option<&os::Build> {
        self.moving
            .as_ref()
            .map(|moving| &moving.to)
            .or(self.build.as_ref().map(|on| &on.build))
            .filter(|belongs_on| *belongs_on != build)
    }
}

impl Runs<'_> {
    pub fn onto(mut self, onto: Onto) -> Self {
        self.onto = Some(onto);
        self
    }
}

pub(crate) fn held_for_a_move(
    conn: &Connection,
    works_on: Option<&os::Build>,
) -> Result<Option<Wait>, Error> {
    let Some(build) = works_on else {
        return Ok(None);
    };
    Ok(open_run(conn)?
        .and_then(|run| run.leaves_behind(build).cloned())
        .map(|to| Wait::RunMoves { to }))
}

pub(crate) fn tell(
    change: &mut Change<'_>,
    run: &Run,
    onto: &Onto,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let Some(from) = &run.build else {
        return Ok(());
    };
    if from.build == onto.build {
        return call_off(change, run.id, actor, now);
    }
    if let Some(replayed) = onto.replayed {
        replayed.refuse_what_was_taken_since(change.sql())?;
    }
    if run
        .moving
        .as_ref()
        .is_some_and(|moving| moving.to == onto.build)
    {
        return Ok(());
    }
    change.transition(
        run.id.0,
        state_of(run.moving.is_some()),
        Event::Tell,
        actor,
        "",
        json!({ "from": from.build, "to": onto.build }),
        now,
    )?;
    change.sql().execute(
        "UPDATE run SET moving_to = ?2, moving_since = max(?3, started_at) WHERE id = ?1",
        params![run.id.0, onto.build.hex(), now.as_millisecond()],
    )?;
    Ok(())
}

pub(crate) fn arrive(
    change: &mut Change<'_>,
    run: RunId,
    at: &os::Build,
    now: Timestamp,
) -> Result<(), Error> {
    end(
        change,
        run,
        Event::Arrive,
        crate::KEEPER_ACTOR,
        json!({ "at": at }),
        now,
    )
}

pub(crate) fn call_off(
    change: &mut Change<'_>,
    run: RunId,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    end(change, run, Event::CallOff, actor, json!({}), now)
}

pub(crate) fn call_off_in_any_schema(
    change: &mut Change<'_>,
    run: RunId,
    actor: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let records_moves: bool = change.sql().query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('run') WHERE name = 'moving_to')",
        [],
        |row| row.get(0),
    )?;
    if records_moves {
        call_off(change, run, actor, now)?;
    }
    Ok(())
}

fn end(
    change: &mut Change<'_>,
    run: RunId,
    event: Event,
    actor: &str,
    detail: serde_json::Value,
    now: Timestamp,
) -> Result<(), Error> {
    let ended = change.sql().execute(
        "UPDATE run SET moving_to = NULL, moving_since = NULL WHERE id = ?1 AND moving_to IS NOT NULL",
        [run.0],
    )? == 1;
    if ended {
        change.transition(run.0, State::Moving, event, actor, "", detail, now)?;
    }
    Ok(())
}

fn state_of(moving: bool) -> State {
    if moving {
        State::Moving
    } else {
        State::INITIAL
    }
}
