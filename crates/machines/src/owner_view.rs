use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotSeen,
    Seen,
    Corrected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    See,
    Correct,
    Change,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "owner_view";
    const INITIAL: Self = S::NotSeen;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotSeen, E::See, S::Seen),
        (S::NotSeen, E::Correct, S::Corrected),
        (S::Seen, E::Correct, S::Corrected),
        (S::Seen, E::Change, S::NotSeen),
        (S::Corrected, E::See, S::Seen),
        (S::Corrected, E::Correct, S::Corrected),
        (S::Corrected, E::Change, S::NotSeen),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn the_owner_can_correct_a_goal_at_any_time() {
        for state in State::iter() {
            assert_eq!(state.on(Event::Correct), Some(State::Corrected), "{state}");
        }
    }

    #[test]
    fn a_change_asks_the_owner_to_look_again_only_at_what_they_looked_at() {
        assert_eq!(State::NotSeen.on(Event::Change), None);
        for state in [State::Seen, State::Corrected] {
            assert_eq!(state.on(Event::Change), Some(State::NotSeen), "{state}");
        }
    }
}
