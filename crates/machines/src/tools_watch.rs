use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Awaited,
    Served,
    ToldMissing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Serve,
    Miss,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "tools_watch";
    const INITIAL: Self = S::Awaited;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Awaited, E::Serve, S::Served),
        (S::Awaited, E::Miss, S::ToldMissing),
        (S::Served, E::Miss, S::ToldMissing),
        (S::ToldMissing, E::Serve, S::Served),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn missing_tools_are_told_once_until_a_server_has_served_the_session_again() {
        assert_eq!(State::ToldMissing.on(Event::Miss), None);
        let served = State::ToldMissing.on(Event::Serve);
        assert_eq!(
            served.and_then(|state| state.on(Event::Miss)),
            Some(State::ToldMissing)
        );
    }
}
