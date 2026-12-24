use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotHeld,
    Held,
    Told,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Hold,
    Tell,
    LetGo,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "held_watch";
    const INITIAL: Self = S::NotHeld;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotHeld, E::Hold, S::Held),
        (S::Held, E::Tell, S::Told),
        (S::Held, E::LetGo, S::NotHeld),
        (S::Told, E::LetGo, S::NotHeld),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_hold_is_told_once_until_it_lets_go() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Tell).is_some(),
                state == State::Held,
                "{state}"
            );
        }
        assert_eq!(State::Told.on(Event::LetGo), Some(State::NotHeld));
    }
}
