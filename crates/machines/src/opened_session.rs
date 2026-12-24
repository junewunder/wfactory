use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    Ended,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    End,
    GoSilent,
    Return,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "opened_session";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::End, S::Ended),
        (S::Open, E::GoSilent, S::Unknown),
        (S::Unknown, E::End, S::Ended),
        (S::Unknown, E::Return, S::Open),
        (S::Ended, E::Return, S::Open),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_conversation_can_be_taken_up_again_however_it_was_left() {
        for left in [State::Ended, State::Unknown] {
            assert_eq!(left.on(Event::Return), Some(State::Open), "{left}");
        }
    }

    #[test]
    fn a_session_known_to_have_ended_is_never_called_unknown() {
        assert_eq!(State::Ended.on(Event::GoSilent), None);
    }
}
