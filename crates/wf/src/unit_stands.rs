use jiff::Timestamp;
use jiff::tz::TimeZone;
use lane::{
    CLAUDE_HOLDER_PREFIX, ItsPullRequest, PullRequestStands, SessionIds, held_by_a_session,
};
use machines::unit::{Event as Change, State};
use store::Store;
use tracker::{Transition, Unit, UnitId};

use crate::hook::{App, Event};

const LONGEST_REASON: usize = 300;

#[derive(Debug, Clone, Default)]
pub(crate) struct AskingSession {
    started_for: Option<UnitId>,
    session: Option<(App, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnitStands {
    pub(crate) says: String,
    pub(crate) landed: bool,
}

impl AskingSession {
    pub(crate) fn of(event: &Event) -> AskingSession {
        AskingSession {
            started_for: event.step.map(|step| step.unit),
            session: Some((event.app, event.session.clone())),
        }
    }

    pub(crate) fn works_on(&self, store: &Store, unit: &Unit) -> anyhow::Result<bool> {
        if self.started_for == Some(unit.id) {
            return Ok(true);
        }
        let Some((holder, (app, session))) = unit.holder.as_ref().zip(self.session.as_ref()) else {
            return Ok(false);
        };
        Ok(*holder == format!("{CLAUDE_HOLDER_PREFIX}{session}")
            || SessionIds::on_record(store.sql()?, &app.to_string(), session)?
                .holder()
                .as_ref()
                == Some(holder))
    }
}

impl UnitStands {
    pub(crate) fn open(says: String) -> UnitStands {
        UnitStands {
            says,
            landed: false,
        }
    }

    fn landed(says: String) -> UnitStands {
        UnitStands { says, landed: true }
    }
}

pub(crate) fn of(
    store: &Store,
    unit: &Unit,
    history: &[Transition],
    now: Timestamp,
) -> anyhow::Result<UnitStands> {
    if let Some(its) = lane::its_pull_request(store, unit, now)?
        && let Some(stands) = of_its_pull_request(&its, unit.state)
    {
        return Ok(stands);
    }
    let entered = history.iter().rev().find(|step| step.from != step.to);
    let since = minute(entered.map_or(unit.created_at, |step| step.at));
    let reason = || entered.map_or_else(String::new, |step| reason(&step.note));
    let says = match unit.state {
        State::Queued => String::from("queued, and no lane works on it now"),
        State::Parked => format!("set aside since {since}{}", reason()),
        State::Dropped => format!("dropped at {since}{}", reason()),
        State::Claimed => claimed(unit, history, since),
        State::Parking | State::Dropping | State::Requeueing => {
            format!("its attempt was called off at {since} and is being stopped")
        }
        State::Waiting => format!("work on it has been paused since {since}{}", reason()),
        State::ReadyToLand => format!("its change is ready and has waited to land since {since}"),
        State::Landing | State::Recalling => {
            format!("its change has been landing since {since}")
        }
        State::Done => {
            return Ok(match tracker::landed_commit(store.sql()?, unit.id)? {
                Some(commit) => UnitStands::landed(format!(
                    "landed at {since} as {}",
                    crate::checks::short(&commit)
                )),
                None if entered.is_some_and(|step| step.event == Change::Land) => {
                    UnitStands::landed(format!("landed at {since}"))
                }
                None => UnitStands::open(format!(
                    "finished at {since} without landing a change{}",
                    reason()
                )),
            });
        }
        State::Stuck => format!("stuck since {since}{}", reason()),
    };
    Ok(UnitStands::open(says))
}

fn claimed(unit: &Unit, history: &[Transition], entered: String) -> String {
    let Some(holder) = &unit.holder else {
        return format!("held since {entered}");
    };
    let since = history
        .iter()
        .find(|step| {
            step.attempt == unit.attempt && step.to == State::Claimed && step.actor == *holder
        })
        .map_or(entered, |step| minute(step.at));
    match tracker::lane_of_holder(holder) {
        Some(lane) => format!("lane {lane} has worked on it since {since}"),
        None if held_by_a_session(holder) => {
            format!("another session has held it since {since}")
        }
        None => format!("{holder} has held it since {since}"),
    }
}

fn of_its_pull_request(its: &ItsPullRequest, state: State) -> Option<UnitStands> {
    let number = its.number;
    match &its.stands {
        PullRequestStands::WaitsToLand { since } => Some(UnitStands::open(format!(
            "its change is ready in pull request #{number} and has waited to land since {}",
            minute(*since)
        ))),
        PullRequestStands::Merged { commit } => Some(UnitStands::landed(format!(
            "its change landed with pull request #{number} as {}",
            crate::checks::short(commit)
        ))),
        PullRequestStands::Closed => Some(UnitStands::open(format!(
            "its pull request #{number} was closed without landing"
        ))),
        PullRequestStands::SentBack => (state == State::Waiting).then(|| {
            UnitStands::open(format!(
                "its pull request #{number} was sent back and waits for a lane to fix it"
            ))
        }),
    }
}

fn reason(note: &str) -> String {
    let note = crate::start::on_one_line(note);
    if note.is_empty() {
        String::new()
    } else {
        format!(": {}", crate::report::cut(&note, LONGEST_REASON))
    }
}

fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}
