use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    KeepsUp,
    Overloaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Overload,
    Ease,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "overload_watch";
    const INITIAL: Self = S::KeepsUp;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::KeepsUp, E::Overload, S::Overloaded),
        (S::Overloaded, E::Ease, S::KeepsUp),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn an_overload_is_recorded_once_until_the_load_eases() {
        assert_eq!(State::Overloaded.on(Event::Overload), None);
        assert_eq!(State::Overloaded.on(Event::Ease), Some(State::KeepsUp));
    }
}
