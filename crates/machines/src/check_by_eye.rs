use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    WaitsForAPerson,
    AsItShouldBe,
    NotAsItShouldBe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SeenRight,
    SeenWrong,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "check_by_eye";
    const INITIAL: Self = S::WaitsForAPerson;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::WaitsForAPerson, E::SeenRight, S::AsItShouldBe),
        (S::WaitsForAPerson, E::SeenWrong, S::NotAsItShouldBe),
        (S::AsItShouldBe, E::SeenRight, S::AsItShouldBe),
        (S::AsItShouldBe, E::SeenWrong, S::NotAsItShouldBe),
        (S::NotAsItShouldBe, E::SeenRight, S::AsItShouldBe),
        (S::NotAsItShouldBe, E::SeenWrong, S::NotAsItShouldBe),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn the_last_answer_on_the_same_files_stands_whatever_was_said_before() {
        for state in State::iter() {
            assert_eq!(state.on(Event::SeenRight), Some(State::AsItShouldBe));
            assert_eq!(state.on(Event::SeenWrong), Some(State::NotAsItShouldBe));
        }
    }
}
