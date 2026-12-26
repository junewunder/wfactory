use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Watching,
    HeldOff,
    Failing,
    Woken,
    TimeOver,
    GivenUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Looked,
    Refused,
    Failed,
    Wake,
    TimeRanOut,
    GiveUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "pull_request_wait";
    const INITIAL: Self = S::Watching;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Watching, E::Looked, S::Watching),
        (S::Watching, E::Refused, S::HeldOff),
        (S::Watching, E::Failed, S::Failing),
        (S::Watching, E::Wake, S::Woken),
        (S::Watching, E::TimeRanOut, S::TimeOver),
        (S::HeldOff, E::Looked, S::Watching),
        (S::HeldOff, E::Refused, S::HeldOff),
        (S::HeldOff, E::Failed, S::Failing),
        (S::HeldOff, E::TimeRanOut, S::TimeOver),
        (S::Failing, E::Looked, S::Watching),
        (S::Failing, E::Refused, S::HeldOff),
        (S::Failing, E::Failed, S::Failing),
        (S::Failing, E::GiveUp, S::GivenUp),
        (S::Failing, E::TimeRanOut, S::TimeOver),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    fn from(event: Event) -> Vec<State> {
        State::iter()
            .filter(|state| state.on(event).is_some())
            .collect()
    }

    #[test]
    fn only_a_look_that_was_answered_wakes_and_only_looks_that_fail_give_up() {
        assert_eq!(from(Event::Wake), [State::Watching]);
        assert_eq!(from(Event::GiveUp), [State::Failing]);
    }

    #[test]
    fn a_rate_limit_ends_no_wait_but_its_time_limit_does_from_everywhere() {
        let going = [State::Watching, State::HeldOff, State::Failing];
        for state in going {
            assert_eq!(state.on(Event::Refused), Some(State::HeldOff));
            assert_eq!(state.on(Event::TimeRanOut), Some(State::TimeOver));
        }
        let over: Vec<State> = State::iter().filter(|state| state.is_final()).collect();
        assert_eq!(over, [State::Woken, State::TimeOver, State::GivenUp]);
    }
}
