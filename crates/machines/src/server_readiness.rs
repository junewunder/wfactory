use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotSeenReady,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SeeReady,
}

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "server_readiness";
    const INITIAL: Self = State::NotSeenReady;
    const TABLE: &'static [(Self, Event, Self)] =
        &[(State::NotSeenReady, Event::SeeReady, State::Ready)];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_run_is_seen_ready_once_and_what_it_has_been_stays_true() {
        assert_eq!(State::NotSeenReady.on(Event::SeeReady), Some(State::Ready));
        assert!(State::Ready.is_final());
    }
}
