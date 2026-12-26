use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Current,
    Outdated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    ReadOrEdit,
    TellOfChange,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "known_content";
    const INITIAL: Self = S::Current;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Current, E::ReadOrEdit, S::Current),
        (S::Current, E::TellOfChange, S::Outdated),
        (S::Outdated, E::ReadOrEdit, S::Current),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_change_is_told_once_until_the_file_is_read_or_edited_again() {
        let told = State::Current.on(Event::TellOfChange).unwrap();
        assert_eq!(told, State::Outdated);
        assert_eq!(told.on(Event::TellOfChange), None);
        assert_eq!(told.on(Event::ReadOrEdit), Some(State::Current));
    }
}
