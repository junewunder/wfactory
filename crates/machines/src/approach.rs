use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    First,
    FirstRefused,
    Second,
    SecondRefused,
    Third,
    NoneLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AnotherAsked,
    TreePutBack,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "approach";
    const INITIAL: Self = S::First;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::First, E::AnotherAsked, S::FirstRefused),
        (S::FirstRefused, E::TreePutBack, S::Second),
        (S::Second, E::AnotherAsked, S::SecondRefused),
        (S::SecondRefused, E::TreePutBack, S::Third),
        (S::Third, E::AnotherAsked, S::NoneLeft),
        (S::NoneLeft, E::AnotherAsked, S::NoneLeft),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_unit_gets_two_new_approaches_and_each_begins_with_its_tree_put_back() {
        let mut state = State::INITIAL;
        for (refused, next) in [
            (State::FirstRefused, State::Second),
            (State::SecondRefused, State::Third),
        ] {
            assert_eq!(state.on(Event::TreePutBack), None);
            assert_eq!(state.on(Event::AnotherAsked), Some(refused));
            assert_eq!(refused.on(Event::AnotherAsked), None);
            assert_eq!(refused.on(Event::TreePutBack), Some(next));
            state = next;
        }
        for state in [state, State::NoneLeft] {
            assert_eq!(state.on(Event::AnotherAsked), Some(State::NoneLeft));
            assert_eq!(state.on(Event::TreePutBack), None);
        }
    }
}
