use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotWaiting,
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Block,
    HandOver,
    Unblock,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "folder_wait";
    const INITIAL: Self = S::NotWaiting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotWaiting, E::Block, S::Waiting),
        (S::Waiting, E::HandOver, S::Waiting),
        (S::Waiting, E::Unblock, S::NotWaiting),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_wait_outlasts_a_new_holder_and_a_job_may_wait_again_after_it() {
        assert_eq!(State::Waiting.on(Event::HandOver), Some(State::Waiting));
        assert_eq!(State::Waiting.on(Event::Unblock), Some(State::NotWaiting));
        assert_eq!(State::NotWaiting.on(Event::Block), Some(State::Waiting));
    }

    #[test]
    fn a_wait_is_begun_once_and_only_a_begun_one_ends() {
        assert_eq!(State::Waiting.on(Event::Block), None);
        assert_eq!(State::NotWaiting.on(Event::Unblock), None);
        assert_eq!(State::NotWaiting.on(Event::HandOver), None);
    }
}
