use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Reading,
    HandedIn,
    Counted,
    NoVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    HandIn,
    Count,
    SetAside,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "asked_review";
    const INITIAL: Self = S::Reading;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Reading, E::HandIn, S::HandedIn),
        (S::HandedIn, E::HandIn, S::HandedIn),
        (S::HandedIn, E::Count, S::Counted),
        (S::Reading, E::SetAside, S::NoVerdict),
        (S::HandedIn, E::SetAside, S::NoVerdict),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_what_a_reviewer_handed_in_counts() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Count).is_some(),
                state == State::HandedIn,
                "{state}"
            );
        }
    }

    #[test]
    fn a_verdict_handed_in_is_set_aside_when_the_reviewer_did_more_than_read() {
        assert_eq!(State::HandedIn.on(Event::SetAside), Some(State::NoVerdict));
    }

    #[test]
    fn a_review_that_ended_takes_no_other_verdict() {
        for state in [State::Counted, State::NoVerdict] {
            assert!(state.is_final(), "{state}");
        }
    }
}
