use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NeverPanicked,
    PanickedOnce,
    PanickedTwice,
    OutOfUse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Panic,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "tool_panics";
    const INITIAL: Self = S::NeverPanicked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NeverPanicked, E::Panic, S::PanickedOnce),
        (S::PanickedOnce, E::Panic, S::PanickedTwice),
        (S::PanickedTwice, E::Panic, S::OutOfUse),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn the_third_panic_puts_a_tool_out_of_use_for_good() {
        let after =
            |panics: usize| (0..panics).try_fold(State::INITIAL, |state, _| state.on(Event::Panic));
        assert_eq!(after(2), Some(State::PanickedTwice));
        assert_eq!(after(3), Some(State::OutOfUse));
        assert_eq!(after(4), None);
    }
}
