use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Unmoved,
    ToldMoved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    MoveApart,
    MoveOntoItsFiles,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "branch_watch";
    const INITIAL: Self = S::Unmoved;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Unmoved, E::MoveApart, S::ToldMoved),
        (S::Unmoved, E::MoveOntoItsFiles, S::ToldMoved),
        (S::ToldMoved, E::MoveOntoItsFiles, S::ToldMoved),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn after_the_first_move_only_one_onto_the_sessions_files_is_told() {
        for event in [Event::MoveApart, Event::MoveOntoItsFiles] {
            assert_eq!(State::Unmoved.on(event), Some(State::ToldMoved));
        }
        assert_eq!(State::ToldMoved.on(Event::MoveApart), None);
        assert_eq!(
            State::ToldMoved.on(Event::MoveOntoItsFiles),
            Some(State::ToldMoved)
        );
    }
}
