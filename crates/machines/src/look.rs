use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Answered,
    Failing,
    SignedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Failed,
    SignInMissing,
    Succeeded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "look";
    const INITIAL: Self = S::Answered;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Answered, E::Failed, S::Failing),
        (S::Answered, E::SignInMissing, S::SignedOut),
        (S::Failing, E::Failed, S::Failing),
        (S::Failing, E::SignInMissing, S::SignedOut),
        (S::Failing, E::Succeeded, S::Answered),
        (S::SignedOut, E::Failed, S::Failing),
        (S::SignedOut, E::SignInMissing, S::SignedOut),
        (S::SignedOut, E::Succeeded, S::Answered),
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
    fn the_last_failed_look_says_whether_a_sign_in_is_missing() {
        for state in State::iter() {
            assert_eq!(state.on(Event::Failed), Some(State::Failing));
            assert_eq!(state.on(Event::SignInMissing), Some(State::SignedOut));
        }
    }

    #[test]
    fn one_look_that_succeeds_ends_every_failure() {
        for state in [State::Failing, State::SignedOut] {
            assert_eq!(state.on(Event::Succeeded), Some(State::Answered));
        }
        assert_eq!(State::Answered.on(Event::Succeeded), None);
    }
}
