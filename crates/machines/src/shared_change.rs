use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Waiting,
    Told,
    Past,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Tell,
    Settle,
    ChangeAgain,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "shared_change";
    const INITIAL: Self = S::Waiting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Waiting, E::Tell, S::Told),
        (S::Waiting, E::Settle, S::Past),
        (S::Past, E::ChangeAgain, S::Waiting),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_session_told_of_a_file_is_never_told_again() {
        assert!(State::Told.is_final());
    }

    #[test]
    fn a_change_committed_before_it_was_told_is_told_only_once_the_file_changes_again() {
        assert_eq!(State::Past.on(Event::Tell), None);
        let again = State::Past.on(Event::ChangeAgain).unwrap();
        assert_eq!(again.on(Event::Tell), Some(State::Told));
    }
}
