use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Uncalled,
    AskedFor,
    Called,
    CalledOnceAsked,
    LeftOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Call,
    Ask,
    SubmitAgain,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "wanted_call";
    const INITIAL: Self = S::Uncalled;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Uncalled, E::Call, S::Called),
        (S::Uncalled, E::Ask, S::AskedFor),
        (S::AskedFor, E::Call, S::CalledOnceAsked),
        (S::AskedFor, E::SubmitAgain, S::LeftOut),
        (S::LeftOut, E::Call, S::CalledOnceAsked),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_call_is_asked_for_once_and_only_before_it_was_made() {
        let asked_from: Vec<State> = State::iter()
            .filter(|state| state.on(Event::Ask).is_some())
            .collect();
        assert_eq!(asked_from, [State::Uncalled]);
        assert!(
            State::TABLE.iter().all(|(_, _, to)| *to != State::Uncalled),
            "nothing leads back to where a call is asked for"
        );
    }

    #[test]
    fn a_session_that_was_asked_ends_with_the_call_or_without_it() {
        assert_eq!(
            State::AskedFor.on(Event::Call),
            Some(State::CalledOnceAsked)
        );
        assert_eq!(State::AskedFor.on(Event::SubmitAgain), Some(State::LeftOut));
    }
}
