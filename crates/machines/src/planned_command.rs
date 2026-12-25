use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotPlanned,
    Planned,
    Running,
    Done,
    Failed,
    Missed,
    Cancelled,
    Dismissed,
    PlannedAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Plan,
    Start,
    Succeed,
    Fail,
    CutOff,
    CannotStart,
    TooLate,
    Cancel,
    Dismiss,
    PlanAgain,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "planned_command";
    const INITIAL: Self = S::NotPlanned;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotPlanned, E::Plan, S::Planned),
        (S::Planned, E::Start, S::Running),
        (S::Planned, E::CannotStart, S::Failed),
        (S::Planned, E::TooLate, S::Missed),
        (S::Planned, E::Cancel, S::Cancelled),
        (S::Running, E::Succeed, S::Done),
        (S::Running, E::Fail, S::Failed),
        (S::Running, E::CutOff, S::Failed),
        (S::Failed, E::Dismiss, S::Dismissed),
        (S::Missed, E::Dismiss, S::Dismissed),
        (S::Failed, E::PlanAgain, S::PlannedAgain),
        (S::Missed, E::PlanAgain, S::PlannedAgain),
    ];
}

impl State {
    pub fn has_ended(self) -> bool {
        !matches!(self, S::NotPlanned | S::Planned | S::Running)
    }

    pub fn needs_the_operator(self) -> bool {
        self.on(E::Dismiss).is_some()
    }
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_planned_command_starts_once_and_never_again_however_it_went() {
        for state in State::iter() {
            let starts = state.on(Event::Start).is_some();
            assert_eq!(starts, state == State::Planned, "{state}");
            for event in Event::iter() {
                if state != State::NotPlanned {
                    assert_ne!(state.on(event), Some(State::Planned), "{state} {event}");
                }
            }
        }
    }

    #[test]
    fn only_a_command_that_has_not_started_is_cancelled_or_missed() {
        for event in [Event::Cancel, Event::TooLate] {
            for state in State::iter() {
                assert_eq!(
                    state.on(event).is_some(),
                    state == State::Planned,
                    "{state}"
                );
            }
        }
    }

    #[test]
    fn only_a_failed_or_missed_command_stands_until_it_is_dismissed_or_planned_again() {
        for state in State::iter() {
            let stands = [State::Failed, State::Missed].contains(&state);
            assert_eq!(state.needs_the_operator(), stands, "{state}");
            for event in [Event::Dismiss, Event::PlanAgain] {
                let settled = state.on(event);
                assert_eq!(settled.is_some(), stands, "{state} {event}");
                assert!(settled.is_none_or(|end| end.is_final() && !end.needs_the_operator()));
            }
        }
    }

    #[test]
    fn a_command_has_ended_once_it_can_no_longer_run() {
        for state in State::iter() {
            let may_run = state == State::NotPlanned
                || state.on(Event::Start).is_some()
                || state.on(Event::Succeed).is_some();
            assert_eq!(state.has_ended(), !may_run, "{state}");
            assert!(state.has_ended() || !state.is_final(), "{state}");
        }
    }
}
