use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Asked,
    Ran,
    DidNotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    CallEnds,
    TurnEnds,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "asked_call";
    const INITIAL: Self = S::Asked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Asked, E::CallEnds, S::Ran),
        (S::Asked, E::TurnEnds, S::DidNotRun),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    #[test]
    fn a_call_a_person_was_asked_about_ran_or_did_not_and_that_stands() {
        assert_eq!(step(State::INITIAL, Event::CallEnds), Ok(State::Ran));
        assert_eq!(step(State::INITIAL, Event::TurnEnds), Ok(State::DidNotRun));
        assert!(State::Ran.is_final() && State::DidNotRun.is_final());
    }
}
