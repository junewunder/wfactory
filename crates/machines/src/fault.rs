use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Planned,
    Injected,
    Undone,
    Struck,
    NeverMet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Inject,
    Undo,
    Strike,
    GiveUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "fault";
    const INITIAL: Self = S::Planned;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Planned, E::Inject, S::Injected),
        (S::Planned, E::Strike, S::Struck),
        (S::Planned, E::GiveUp, S::NeverMet),
        (S::Injected, E::Undo, S::Undone),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn an_injected_fault_can_only_be_undone() {
        assert_eq!(State::Injected.on(Event::Undo), Some(State::Undone));
        assert_eq!(State::Injected.on(Event::GiveUp), None);
        assert_eq!(State::Injected.on(Event::Inject), None);
    }

    #[test]
    fn a_fault_is_injected_at_most_once() {
        assert_eq!(State::Undone.on(Event::Inject), None);
        assert_eq!(State::NeverMet.on(Event::Inject), None);
        assert_eq!(State::Struck.on(Event::Strike), None);
    }

    #[test]
    fn a_fault_struck_with_nothing_to_undo_is_over_at_once() {
        assert_eq!(State::Planned.on(Event::Strike), Some(State::Struck));
        assert!(State::Struck.is_final());
    }
}
