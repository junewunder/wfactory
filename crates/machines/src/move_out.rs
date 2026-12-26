use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Planned,
    Committed,
    Checked,
    Restored,
    Told,
    GivenUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Commit,
    Check,
    Restore,
    Tell,
    GiveUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "move_out";
    const INITIAL: Self = S::Planned;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Planned, E::Commit, S::Committed),
        (S::Planned, E::GiveUp, S::GivenUp),
        (S::Committed, E::Check, S::Checked),
        (S::Committed, E::GiveUp, S::GivenUp),
        (S::Checked, E::Restore, S::Restored),
        (S::Restored, E::Tell, S::Told),
    ];
}

impl State {
    pub fn is_under_way(self) -> bool {
        self.on(E::Tell).is_none() && !self.is_final()
    }
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn the_shared_checkout_is_restored_only_once_the_new_tree_was_checked() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Restore).is_some(),
                state == State::Checked,
                "{state}"
            );
            if state.on(Event::GiveUp).is_some() {
                assert!(state.on(Event::Restore).is_none(), "{state}");
            }
        }
    }

    #[test]
    fn a_session_is_told_once_and_only_of_a_move_that_is_whole() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Tell).is_some(),
                state == State::Restored,
                "{state}"
            );
        }
        assert!(State::Told.is_final());
        let under_way: Vec<State> = State::iter().filter(|state| state.is_under_way()).collect();
        assert_eq!(
            under_way,
            [State::Planned, State::Committed, State::Checked]
        );
    }
}
