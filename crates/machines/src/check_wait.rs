use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Waiting,
    Told,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    TellTheEnd,
    Leave,
    FindItsServerGone,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "check_wait";
    const INITIAL: Self = S::Waiting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Waiting, E::TellTheEnd, S::Told),
        (S::Waiting, E::Leave, S::Left),
        (S::Waiting, E::FindItsServerGone, S::Left),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_wait_ends_once_whichever_way_and_is_never_taken_up_again() {
        for event in Event::iter() {
            assert!(
                State::Waiting.on(event).is_some_and(State::is_final),
                "{event}"
            );
        }
        assert!(!State::Waiting.is_final());
    }
}
