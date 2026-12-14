use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Asking,
    Waiting,
    Admitted,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Refused,
    Admitted,
    Left,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "room_wait";
    const INITIAL: Self = S::Asking;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Asking, E::Refused, S::Waiting),
        (S::Asking, E::Admitted, S::Admitted),
        (S::Asking, E::Left, S::Left),
        (S::Waiting, E::Refused, S::Waiting),
        (S::Waiting, E::Admitted, S::Admitted),
        (S::Waiting, E::Left, S::Left),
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
    fn a_wait_begins_only_at_a_refusal_and_lasts_through_every_later_one() {
        assert_eq!(State::Asking.on(Event::Refused), Some(State::Waiting));
        assert_eq!(State::Waiting.on(Event::Refused), Some(State::Waiting));
    }

    #[test]
    fn a_wait_that_was_admitted_or_left_is_over_and_hears_nothing_more() {
        for over in [State::Admitted, State::Left] {
            assert!(over.is_final());
            for event in Event::iter() {
                assert_eq!(over.on(event), None, "{over} on {event}");
            }
        }
    }
}
