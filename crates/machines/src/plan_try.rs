use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Untried,
    Held,
    Started,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Take,
    Start,
    GiveBack,
    RefusalEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "plan_try";
    const INITIAL: Self = S::Untried;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Untried, E::Take, S::Held),
        (S::Held, E::Take, S::Held),
        (S::Held, E::Start, S::Started),
        (S::Held, E::GiveBack, S::Untried),
        (S::Held, E::RefusalEnded, S::Untried),
        (S::Started, E::Take, S::Held),
        (S::Started, E::RefusalEnded, S::Untried),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_a_held_try_starts_or_is_given_back_and_any_try_can_be_taken_over() {
        for state in State::iter() {
            let held = state == State::Held;
            assert_eq!(state.on(Event::Start).is_some(), held, "{state}");
            assert_eq!(state.on(Event::GiveBack).is_some(), held, "{state}");
            assert_eq!(state.on(Event::Take), Some(State::Held), "{state}");
        }
    }

    #[test]
    fn the_end_of_the_refusal_ends_every_try() {
        for state in State::iter().filter(|state| *state != State::INITIAL) {
            assert_eq!(
                state.on(Event::RefusalEnded),
                Some(State::Untried),
                "{state}"
            );
        }
    }
}
