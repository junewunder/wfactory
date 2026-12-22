use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Serving,
    Out,
    SignedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Failed,
    SignInRefused,
    Served,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "provider";
    const INITIAL: Self = S::Serving;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Serving, E::Failed, S::Out),
        (S::Serving, E::SignInRefused, S::SignedOut),
        (S::Out, E::Failed, S::Out),
        (S::Out, E::SignInRefused, S::SignedOut),
        (S::Out, E::Served, S::Serving),
        (S::SignedOut, E::Failed, S::SignedOut),
        (S::SignedOut, E::SignInRefused, S::SignedOut),
        (S::SignedOut, E::Served, S::Serving),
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
    fn a_failure_begins_an_outage_and_only_a_served_session_ends_it() {
        assert_eq!(State::Serving.on(Event::Failed), Some(State::Out));
        assert_eq!(State::Out.on(Event::Failed), Some(State::Out));
        assert_eq!(State::Out.on(Event::Served), Some(State::Serving));
        assert_eq!(State::Serving.on(Event::Served), None);
    }

    #[test]
    fn a_refused_sign_in_stands_through_other_failures_until_a_session_is_served() {
        for state in State::iter() {
            assert_eq!(state.on(Event::SignInRefused), Some(State::SignedOut));
        }
        assert_eq!(State::SignedOut.on(Event::Failed), Some(State::SignedOut));
        assert_eq!(State::SignedOut.on(Event::Served), Some(State::Serving));
    }
}
