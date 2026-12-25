use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Free,
    ConflictedOnce,
    KeptStill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    HeadConflicts,
    Landed,
    NoLongerOpen,
    LimitPassed,
    SetApart,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "kept_still";
    const INITIAL: Self = S::Free;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Free, E::HeadConflicts, S::ConflictedOnce),
        (S::ConflictedOnce, E::HeadConflicts, S::KeptStill),
        (S::ConflictedOnce, E::Landed, S::Free),
        (S::ConflictedOnce, E::NoLongerOpen, S::Free),
        (S::ConflictedOnce, E::SetApart, S::Free),
        (S::KeptStill, E::HeadConflicts, S::KeptStill),
        (S::KeptStill, E::Landed, S::Free),
        (S::KeptStill, E::NoLongerOpen, S::Free),
        (S::KeptStill, E::LimitPassed, S::Free),
        (S::KeptStill, E::SetApart, S::Free),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn files_are_kept_still_from_the_second_head_that_conflicts() {
        assert_eq!(
            State::INITIAL.on(Event::HeadConflicts),
            Some(State::ConflictedOnce)
        );
        for state in [State::ConflictedOnce, State::KeptStill] {
            assert_eq!(state.on(Event::HeadConflicts), Some(State::KeptStill));
        }
    }

    #[test]
    fn one_set_apart_frees_its_files_since_it_waits_until_the_others_landed() {
        for state in [State::ConflictedOnce, State::KeptStill] {
            assert_eq!(state.on(Event::SetApart), Some(State::Free), "{state}");
        }
    }

    #[test]
    fn landing_closing_and_the_limit_each_free_the_files_and_forget_the_conflicts() {
        for ends in [Event::Landed, Event::NoLongerOpen, Event::LimitPassed] {
            assert_eq!(State::KeptStill.on(ends), Some(State::Free), "{ends}");
        }
        assert_eq!(State::ConflictedOnce.on(Event::LimitPassed), None);
    }
}
