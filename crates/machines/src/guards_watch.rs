use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NothingCalled,
    CalledUnheard,
    HooksHeard,
    ToldUnguarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AnswerCall,
    HearHook,
    HearNoHook,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "guards_watch";
    const INITIAL: Self = S::NothingCalled;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NothingCalled, E::AnswerCall, S::CalledUnheard),
        (S::NothingCalled, E::HearHook, S::HooksHeard),
        (S::CalledUnheard, E::HearHook, S::HooksHeard),
        (S::CalledUnheard, E::HearNoHook, S::ToldUnguarded),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    #[test]
    fn only_an_answered_call_lets_the_absence_of_hooks_be_told_and_only_once() {
        assert_eq!(State::INITIAL.on(Event::HearNoHook), None);
        let called = step(State::INITIAL, Event::AnswerCall).unwrap();
        let told = step(called, Event::HearNoHook).unwrap();
        assert_eq!(told, State::ToldUnguarded);
        assert!(told.is_final());
        assert!(State::HooksHeard.is_final());
    }
}
