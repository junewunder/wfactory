use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NoneOpen,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    FailAnew,
    FailTheSame,
    Settle,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "failed_stack";
    const INITIAL: Self = S::NoneOpen;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NoneOpen, E::FailAnew, S::Open),
        (S::Open, E::FailAnew, S::Open),
        (S::Open, E::FailTheSame, S::Open),
        (S::Open, E::Settle, S::NoneOpen),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_failure_is_the_same_only_as_one_that_is_still_open() {
        assert_eq!(State::NoneOpen.on(Event::FailTheSame), None);
        assert_eq!(State::Open.on(Event::FailTheSame), Some(State::Open));
        assert_eq!(State::Open.on(Event::FailAnew), Some(State::Open));
        assert_eq!(State::Open.on(Event::Settle), Some(State::NoneOpen));
    }
}
