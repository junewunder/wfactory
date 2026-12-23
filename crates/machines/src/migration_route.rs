use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Old,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Advance,
    Return,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "migration_route";
    const INITIAL: Self = S::Old;
    const TABLE: &'static [(Self, Event, Self)] =
        &[(S::Old, E::Advance, S::New), (S::New, E::Return, S::Old)];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_route_starts_on_the_old_side_and_can_always_go_back_to_it() {
        assert_eq!(State::INITIAL, State::Old);
        assert_eq!(State::Old.on(Event::Advance), Some(State::New));
        assert_eq!(State::New.on(Event::Return), Some(State::Old));
    }

    #[test]
    fn a_route_moves_only_to_the_side_it_is_not_on() {
        assert_eq!(State::Old.on(Event::Return), None);
        assert_eq!(State::New.on(Event::Advance), None);
    }
}
