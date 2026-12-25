use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotKept,
    Kept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Keep,
    GiveToUnit,
    IssueClosed,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "kept_priority";
    const INITIAL: Self = S::NotKept;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotKept, E::Keep, S::Kept),
        (S::Kept, E::Keep, S::Kept),
        (S::Kept, E::GiveToUnit, S::NotKept),
        (S::Kept, E::IssueClosed, S::NotKept),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_kept_priority_can_be_changed_and_is_given_to_one_unit_only() {
        assert_eq!(State::Kept.on(Event::Keep), Some(State::Kept));
        assert_eq!(State::Kept.on(Event::GiveToUnit), Some(State::NotKept));
        assert_eq!(State::NotKept.on(Event::GiveToUnit), None);
        assert_eq!(State::NotKept.on(Event::IssueClosed), None);
    }
}
