use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Answering,
    BackingOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Refused,
    Answered,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "github";
    const INITIAL: Self = S::Answering;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Answering, E::Refused, S::BackingOff),
        (S::BackingOff, E::Refused, S::BackingOff),
        (S::BackingOff, E::Answered, S::Answering),
    ];
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn states_and_events_parse_back_from_snake_case() {
        for state in State::iter() {
            assert_eq!(State::from_str(&state.to_string()).unwrap(), state);
        }
        for event in Event::iter() {
            assert_eq!(Event::from_str(&event.to_string()).unwrap(), event);
        }
    }

    #[test]
    fn a_refusal_begins_a_back_off_and_a_later_one_keeps_it() {
        assert_eq!(State::Answering.on(Event::Refused), Some(State::BackingOff));
        assert_eq!(
            State::BackingOff.on(Event::Refused),
            Some(State::BackingOff)
        );
    }

    #[test]
    fn only_an_answer_ends_a_back_off_and_neither_state_is_final() {
        assert_eq!(
            State::BackingOff.on(Event::Answered),
            Some(State::Answering)
        );
        assert_eq!(State::Answering.on(Event::Answered), None);
        for state in State::iter() {
            assert!(!state.is_final(), "{state}");
        }
    }
}
