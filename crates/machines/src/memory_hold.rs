use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotHeld,
    Held,
    Taken,
    GivenBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    LacksOnlyMemory,
    CouldNotUseIt,
    Admitted,
    PlaceEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "memory_hold";
    const INITIAL: Self = S::NotHeld;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotHeld, E::LacksOnlyMemory, S::Held),
        (S::NotHeld, E::CouldNotUseIt, S::NotHeld),
        (S::Held, E::LacksOnlyMemory, S::Held),
        (S::Held, E::CouldNotUseIt, S::NotHeld),
        (S::Held, E::Admitted, S::Taken),
        (S::Held, E::PlaceEnded, S::GivenBack),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn memory_is_held_only_from_a_refusal_for_nothing_but_memory() {
        for event in Event::iter() {
            assert_eq!(
                State::NotHeld.on(event) == Some(State::Held),
                event == Event::LacksOnlyMemory,
                "{event}"
            );
        }
    }

    #[test]
    fn held_memory_stays_held_only_while_its_check_lacks_nothing_else() {
        for event in Event::iter() {
            assert_eq!(
                State::Held.on(event) == Some(State::Held),
                event == Event::LacksOnlyMemory,
                "{event}"
            );
        }
        assert_eq!(
            State::Held.on(Event::CouldNotUseIt),
            Some(State::NotHeld),
            "a check that cannot use the memory now may hold it again later"
        );
    }

    #[test]
    fn a_hold_is_over_once_its_check_started_or_left_the_line() {
        for over in [Event::Admitted, Event::PlaceEnded] {
            assert!(State::Held.on(over).is_some_and(Machine::is_final));
        }
    }
}
