use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Waiting,
    Sending,
    PutOff,
    Held,
    Taken,
    Gathered,
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Send,
    Take,
    Fail,
    KeeperGone,
    Hold,
    Gather,
    Settle,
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
        (S::Waiting, E::Hold, S::Held),
        (S::PutOff, E::Hold, S::Held),
        (S::Held, E::Gather, S::Gathered),
        (S::Held, E::Settle, S::Settled),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_message_ends_once_it_is_taken_or_was_held_and_went_out_with_others_or_was_settled() {
        let ends: Vec<State> = State::iter().filter(|state| state.is_final()).collect();
        assert_eq!(ends, [State::Taken, State::Gathered, State::Settled]);
        for state in [State::Waiting, State::PutOff] {
            assert_eq!(state.on(Event::Send), Some(State::Sending));
        }
    }

    #[test]
    fn a_message_whose_keeper_went_before_the_answer_was_recorded_is_sent_again() {
        assert_eq!(State::Sending.on(Event::KeeperGone), Some(State::Waiting));
    }

    #[test]
    fn a_held_message_is_never_sent_by_itself_and_one_on_its_way_is_not_held() {
        assert_eq!(State::Held.on(Event::Send), None);
        assert_eq!(State::Sending.on(Event::Hold), None);
    }
}
