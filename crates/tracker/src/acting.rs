use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use strum::{Display, EnumIter};

use crate::{
    Error, FACTORY_ACTOR, Grantable, KEEPER_ACTOR, LANDER_ACTOR, OWNER_ACTOR, Question, Run,
    STACK_LANDER_ACTOR, TRACKER_ACTOR, Unit, UnitId, lane_of_holder, load,
};

pub const OWNER_ACTED_EVENT: &str = "owner.acted";
pub const NO_STOP_TIME: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum OwnerAction {
    Requeue,
    Note,
    Park,
    Unpark,
    Recall,
    Drop,
    Prioritize,
    Answer,
    Withdraw,
    Resize,
    Up,
    Down,
    MoveBack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acting {
    name: String,
    reason: String,
}

impl Default for Acting {
    fn default() -> Acting {
        Acting {
            name: OWNER_ACTOR.to_owned(),
            reason: String::new(),
        }
    }
}

impl Acting {
    pub fn new(name: &str, reason: &str) -> Result<Acting, Error> {
        if name.is_empty()
            || name.contains(|c: char| c.is_whitespace() || c.is_control())
            || is_part_of_wf(name)
        {
            return Err(Error::BadActingName(name.to_owned()));
        }
        if name != OWNER_ACTOR && reason.trim().is_empty() {
            return Err(Error::ActingWithoutReason(name.to_owned()));
        }
        Ok(Acting {
            name: name.to_owned(),
            reason: reason.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_owner(&self) -> bool {
        self.name == OWNER_ACTOR
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

pub(crate) fn is_part_of_wf(actor: &str) -> bool {
    [
        TRACKER_ACTOR,
        LANDER_ACTOR,
        STACK_LANDER_ACTOR,
        KEEPER_ACTOR,
        FACTORY_ACTOR,
    ]
    .contains(&actor)
        || lane_of_holder(actor).is_some()
        || actor
            .strip_prefix(LANDER_ACTOR)
            .is_some_and(|scope| scope.starts_with('.'))
}

pub(crate) struct UnitStood {
    id: UnitId,
    title: String,
    state: State,
    latest_note: Option<String>,
}

impl UnitStood {
    pub(crate) fn read(conn: &Connection, id: UnitId) -> Result<UnitStood, Error> {
        let Unit { title, state, .. } = load(conn, id)?;
        let latest_note = conn
            .query_row(
                "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 AND note != ''
                 ORDER BY id DESC LIMIT 1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(UnitStood {
            id,
            title,
            state,
            latest_note,
        })
    }
}

pub(crate) enum Stood<'a> {
    Unit(&'a UnitStood),
    Question(&'a Question),
    Run {
        before: Option<&'a Run>,
        after: &'a Run,
    },
}

pub(crate) fn log_owner_action(
    actor: &str,
    action: OwnerAction,
    reason: &str,
    used: &[Grantable],
    stood: &Stood<'_>,
) {
    let grant = (!used.is_empty()).then(|| {
        used.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    });
    let (unit, question, run) = match stood {
        Stood::Unit(unit) => (Some(*unit), None, None),
        Stood::Question(question) => (None, Some(*question), None),
        Stood::Run { before, after } => (None, None, Some((*before, *after))),
    };
    let before = run.and_then(|(before, _)| before);
    let after = run.map(|(_, after)| after);
    let stop_time = |run: &Run| {
        run.until
            .map_or_else(|| NO_STOP_TIME.to_owned(), |until| until.to_string())
    };
    tracing::debug!(
        name: OWNER_ACTED_EVENT,
        actor,
        action = %action,
        reason,
        grant,
        unit = unit.map(|unit| unit.id.0),
        question = question.map(|question| question.id.0),
        run = after.map(|run| run.id.0),
        title = unit
            .map(|unit| unit.title.as_str())
            .or(question.map(|question| question.title.as_str())),
        state = unit.map(|unit| unit.state.to_string()),
        latest_note = unit.and_then(|unit| unit.latest_note.as_deref()),
        lanes_before = before.map(|run| run.lanes),
        lanes_after = after.map(|run| run.lanes),
        until_before = before.map(stop_time),
        until_after = after.map(stop_time),
        "owner.acted"
    );
}
