use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Heard,
    FailedOnce,
    FailedTwice,
    LeftOut,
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
    const NAME: &'static str = "hook_handler";
    const INITIAL: Self = S::Heard;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Heard, E::Fail, S::FailedOnce),
        (S::FailedOnce, E::Fail, S::FailedTwice),
        (S::FailedOnce, E::Recover, S::Heard),
        (S::FailedTwice, E::Fail, S::LeftOut),
        (S::FailedTwice, E::Recover, S::Heard),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    fn after(events: &[Event]) -> State {
        events
            .iter()
            .fold(State::INITIAL, |state, event| step(state, *event).unwrap())
    }

    #[test]
    fn only_three_failures_in_a_row_leave_a_handler_out_and_nothing_brings_it_back() {
        use Event::{Fail, Recover};
        assert_eq!(
            after(&[Fail, Fail, Recover, Fail, Fail]),
            State::FailedTwice
        );
        assert_eq!(after(&[Fail, Fail, Fail]), State::LeftOut);
        assert!(State::LeftOut.is_final());
    }
}
