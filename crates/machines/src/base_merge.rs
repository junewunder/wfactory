use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Merging,
    LeftToTheSession,
    Merged,
    Undone,
    EndedElsewhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Leave,
    Commit,
    Undo,
    EndElsewhere,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "base_merge";
    const INITIAL: Self = S::Merging;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Merging, E::Leave, S::LeftToTheSession),
        (S::Merging, E::Commit, S::Merged),
        (S::Merging, E::Undo, S::Undone),
        (S::Merging, E::EndElsewhere, S::EndedElsewhere),
        (S::LeftToTheSession, E::Commit, S::Merged),
        (S::LeftToTheSession, E::Undo, S::Undone),
        (S::LeftToTheSession, E::EndElsewhere, S::EndedElsewhere),
        (S::Merged, E::Undo, S::Undone),
    ];
}

impl State {
    pub fn is_under_way(self) -> bool {
        self.on(E::Commit).is_some()
    }
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_merge_can_be_undone_until_it_is_undone_or_ended_by_someone_else() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Undo).is_some(),
                state.is_under_way() || state == State::Merged,
                "{state}"
            );
        }
    }

    #[test]
    fn a_merge_is_committed_once() {
        let under_way: Vec<State> = State::iter().filter(|state| state.is_under_way()).collect();
        assert_eq!(under_way, [State::Merging, State::LeftToTheSession]);
        assert!(State::Merged.on(Event::Commit).is_none());
    }
}
