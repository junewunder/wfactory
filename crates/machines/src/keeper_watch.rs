use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Keeps,
    Failing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Fail,
    Recover,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "keeper_watch";
    const INITIAL: Self = S::Keeps;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Keeps, E::Fail, S::Failing),
        (S::Failing, E::Recover, S::Keeps),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_failing_keeper_is_recorded_once_until_it_recovers() {
        assert_eq!(State::Failing.on(Event::Fail), None);
        assert_eq!(State::Failing.on(Event::Recover), Some(State::Keeps));
    }
}
