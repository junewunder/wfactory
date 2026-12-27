use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use strum::{Display, EnumIter};

use crate::session_settings::in_words;
use crate::{
    Error, Exemption, FACTORY_ACTOR, GoalLane, Grantable, KEEPER_ACTOR, KeptPriority, LANDER_ACTOR,
    OWNER_ACTOR, ParkedIssue, PlannedCommand, Question, Run, RunId, STACK_LANDER_ACTOR,
    SettingPlace, SettingsChanged, TIMER_ACTOR, TRACKER_ACTOR, Unit, UnitId, lane_of_holder, load,
};

pub const OWNER_ACTED_EVENT: &str = "owner.acted";
pub const NO_STOP_TIME: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum OwnerAction {
    Requeue,
    Note,
    Edit,
    Tell,
    RepairNote,
    Park,
    Unpark,
    Recall,
    Drop,
    Done,
    Prioritize,
    Answer,
    Withdraw,
    Resize,
    Up,
    Down,
    Hold,
    GoOn,
    MoveBack,
    MergeHere,
    StopMerging,
    Restart,
    StartGoalLane,
    SetLaneGoal,
    ReadLaneGoal,
    EndGoalLane,
    Exempt,
    Unexempt,
    PlanCommand,
    CancelPlannedCommand,
    DismissPlannedCommand,
    SetMachineLimit,
    UnsetMachineLimit,
    SetSettings,
    ClearSettings,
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

    #[deprecated(note = "use is_operator")]
    pub fn is_owner(&self) -> bool {
        self.is_operator()
    }

    pub fn is_operator(&self) -> bool {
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
        TIMER_ACTOR,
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
    GoalLane {
        before: Option<&'a GoalLane>,
        after: &'a GoalLane,
    },
    Exemption(&'a Exemption),
    KeptPriority(&'a KeptPriority),
    ParkedIssue(&'a ParkedIssue),
    PlannedCommand(&'a PlannedCommand),
    MachineLimit(&'a LimitChanged),
    ClaimHold(&'a HoldChanged),
    Settings(&'a SettingsChanged),
    Repair(&'a RepairNoted),
    Restart {
        run: RunId,
        names: &'a str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitChanged {
    pub limit: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

pub fn log_limit_changed(acting: &Acting, action: OwnerAction, changed: &LimitChanged) {
    log_owner_action(
        acting.name(),
        action,
        acting.reason(),
        &[],
        &Stood::MachineLimit(changed),
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldChanged {
    pub run: RunId,
    pub before: Option<String>,
    pub after: Option<String>,
}

pub fn log_hold_changed(acting: &Acting, action: OwnerAction, changed: &HoldChanged) {
    log_owner_action(
        acting.name(),
        action,
        acting.reason(),
        &[],
        &Stood::ClaimHold(changed),
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairNoted {
    pub pull_request: u64,
    pub head: String,
    pub comment: String,
    pub text: String,
    pub sent_back: bool,
}

pub fn log_repair_noted(acting: &Acting, noted: &RepairNoted) {
    log_owner_action(
        acting.name(),
        OwnerAction::RepairNote,
        acting.reason(),
        &[],
        &Stood::Repair(noted),
    );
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
    let (mut unit, mut question, mut run, mut goal_lane, mut exemption, mut planned) =
        (None, None, None, None, None, None);
    let (mut machine_limit, mut settings, mut hold, mut kept, mut parked, mut repair) =
        (None, None, None, None, None, None);
    let mut restart = None;
    match stood {
        Stood::Unit(stood) => unit = Some(*stood),
        Stood::Question(stood) => question = Some(*stood),
        Stood::Run { before, after } => run = Some((*before, *after)),
        Stood::GoalLane { before, after } => goal_lane = Some((*before, *after)),
        Stood::Exemption(stood) => exemption = Some(*stood),
        Stood::KeptPriority(stood) => kept = Some(*stood),
        Stood::ParkedIssue(stood) => parked = Some(*stood),
        Stood::PlannedCommand(stood) => planned = Some(*stood),
        Stood::MachineLimit(changed) => machine_limit = Some(*changed),
        Stood::ClaimHold(changed) => hold = Some(*changed),
        Stood::Repair(noted) => repair = Some(*noted),
        Stood::Restart { run, names } => restart = Some((*run, *names)),
        Stood::Settings(changed) => settings = Some(*changed),
    }
    let (run_set, unit_set) = match settings.map(|changed| &changed.place) {
        Some(SettingPlace::Run(run)) => (Some(*run), None),
        Some(SettingPlace::Unit(unit)) => (None, Some(*unit)),
        Some(SettingPlace::Kind(_)) | None => (None, None),
    };
    let goal_before = goal_lane.and_then(|(before, _)| before);
    let goal_after = goal_lane.map(|(_, after)| after);
    let before = run.and_then(|(before, _)| before);
    let after = run.map(|(_, after)| after);
    let mine = before.is_some_and(|run| run.mine) || after.is_some_and(|run| run.mine);
    let stop_time = |run: &Run| {
        run.until
            .map_or_else(|| NO_STOP_TIME.to_owned(), |until| until.to_string())
    };
    let once_landed = |run: &Run| {
        run.finish.as_ref().map(|finish| {
            finish
                .by
                .map_or_else(|| NO_STOP_TIME.to_owned(), |by| by.to_string())
        })
    };
    tracing::debug!(
        name: OWNER_ACTED_EVENT,
        actor,
        action = %action,
        reason,
        grant,
        unit = unit
            .map(|unit| unit.id)
            .or(exemption.and_then(|exemption| exemption.unit))
            .or(unit_set)
            .map(|unit| unit.0),
        key = exemption
            .map(|exemption| exemption.key.as_str())
            .or(kept.map(|kept| kept.key.as_str()))
            .or(parked.map(|parked| parked.key.as_str())),
        question = question.map(|question| question.id.0),
        run = after
            .map(|run| run.id.0)
            .or(goal_after.map(|lane| lane.run.0))
            .or(run_set.map(|run| run.0))
            .or(hold.map(|hold| hold.run.0))
            .or(restart.map(|(run, _)| run.0)),
        restarted = restart.map(|(_, names)| names),
        title = unit
            .map(|unit| unit.title.as_str())
            .or(question.map(|question| question.title.as_str()))
            .or(exemption.and_then(|exemption| exemption.title.as_deref())),
        state = unit.map(|unit| unit.state.to_string()),
        latest_note = unit.and_then(|unit| unit.latest_note.as_deref()),
        lanes_before = before.map(|run| run.lanes),
        lanes_after = after.map(|run| run.lanes),
        mine_before = before.filter(|_| mine).map(|run| run.mine),
        mine_after = after.filter(|_| mine).map(|run| run.mine),
        until_before = before.map(stop_time),
        until_after = after.map(stop_time),
        until_empty_before = before.map(|run| run.until_empty),
        until_empty_after = after.map(|run| run.until_empty),
        once_landed_before = before.and_then(once_landed),
        once_landed_after = after.and_then(once_landed),
        hours_before = before.and_then(|run| run.hours).map(|hours| hours.to_string()),
        hours_after = after.and_then(|run| run.hours).map(|hours| hours.to_string()),
        queue_cap_before = before.and_then(|run| run.queue_cap).map(std::num::NonZeroU32::get),
        queue_cap_after = after.and_then(|run| run.queue_cap).map(std::num::NonZeroU32::get),
        goal_lane = goal_after.map(|lane| lane.name.as_str()),
        goal_before = goal_before.map(|lane| lane.goal.text.as_str()),
        goal_after = goal_after.map(|lane| lane.goal.text.as_str()),
        reading = goal_after
            .and_then(|lane| lane.latest_reading.as_ref())
            .map(|reading| reading.value),
        planned_command = planned.map(|planned| planned.id),
        command = planned.map(|planned| planned.words.join(" ")),
        planned_for = planned.map(|planned| planned.at.to_string()),
        limit = machine_limit.map(|changed| changed.limit.as_str()),
        limit_before = machine_limit.and_then(|changed| changed.before.as_deref()),
        limit_after = machine_limit.and_then(|changed| changed.after.as_deref()),
        hold_until_before = hold.and_then(|hold| hold.before.as_deref()),
        hold_until_after = hold.and_then(|hold| hold.after.as_deref()),
        pull_request = repair.map(|noted| noted.pull_request),
        head = repair.map(|noted| noted.head.as_str()),
        comment = repair.map(|noted| noted.comment.as_str()),
        repair_note = repair.map(|noted| noted.text.as_str()),
        sent_back = repair.map(|noted| noted.sent_back),
        settings_of = settings.map(|changed| changed.place.to_string()),
        settings_before = settings.and_then(|changed| in_words(&changed.before)),
        settings_after = settings.and_then(|changed| in_words(&changed.after)),
        "owner.acted"
    );
}
