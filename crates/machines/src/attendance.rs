use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NoOverseer,
    Attended,
    WaitingForNews,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Attend,
    Wait,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "attendance";
    const INITIAL: Self = S::NoOverseer;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NoOverseer, E::Attend, S::Attended),
        (S::Attended, E::Attend, S::Attended),
        (S::Attended, E::Wait, S::WaitingForNews),
        (S::WaitingForNews, E::Wait, S::WaitingForNews),
        (S::WaitingForNews, E::Attend, S::Attended),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_wait_never_makes_an_overseer() {
        assert_eq!(State::NoOverseer.on(Event::Wait), None);
    }

    #[test]
    fn an_overseer_can_attend_at_any_time_and_has_not_waited_yet() {
        for state in State::iter() {
            assert_eq!(state.on(Event::Attend), Some(State::Attended), "{state}");
        }
    }
}
