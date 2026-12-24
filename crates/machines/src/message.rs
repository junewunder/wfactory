use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Waiting,
    Sending,
    PutOff,
    Taken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Send,
    Take,
    Fail,
    KeeperGone,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "message";
    const INITIAL: Self = S::Waiting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Waiting, E::Send, S::Sending),
        (S::Sending, E::Take, S::Taken),
        (S::Sending, E::Fail, S::PutOff),
        (S::Sending, E::KeeperGone, S::Waiting),
        (S::PutOff, E::Send, S::Sending),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_message_ends_only_once_it_is_taken() {
        assert!(State::Taken.is_final());
        for state in [State::Waiting, State::PutOff] {
            assert_eq!(state.on(Event::Send), Some(State::Sending));
        }
    }

    #[test]
    fn a_message_whose_keeper_went_before_the_answer_was_recorded_is_sent_again() {
        assert_eq!(State::Sending.on(Event::KeeperGone), Some(State::Waiting));
    }
}
