use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Unsent,
    Waiting,
    Read,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Leave,
    Bring,
    Expire,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "session_word";
    const INITIAL: Self = S::Unsent;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Unsent, E::Leave, S::Waiting),
        (S::Waiting, E::Bring, S::Read),
        (S::Waiting, E::Expire, S::Dropped),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_word_is_brought_or_dropped_only_while_it_waits_and_then_it_is_over() {
        for event in [Event::Bring, Event::Expire] {
            for state in State::iter() {
                let to = state.on(event);
                assert_eq!(to.is_some(), state == State::Waiting, "{state} {event}");
                assert!(to.is_none_or(State::is_final), "{state} {event}");
            }
        }
    }
}
