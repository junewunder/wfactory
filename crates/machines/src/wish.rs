use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Unfiled,
    Filing,
    KeptForItsSession,
    OpenToLanes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    File,
    Filed,
    TakenFromAListing,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "wish";
    const INITIAL: Self = S::Unfiled;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Unfiled, E::File, S::Filing),
        (S::Filing, E::File, S::Filing),
        (S::Filing, E::Filed, S::KeptForItsSession),
        (S::KeptForItsSession, E::TakenFromAListing, S::OpenToLanes),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_wish_is_filed_once_however_often_it_is_tried_and_only_a_listing_opens_it_to_lanes() {
        assert_eq!(State::Filing.on(Event::File), Some(State::Filing));
        for filed in [State::KeptForItsSession, State::OpenToLanes] {
            assert_eq!(filed.on(Event::File), None);
            assert_eq!(filed.on(Event::Filed), None);
        }
        for state in [State::Unfiled, State::Filing] {
            assert_eq!(state.on(Event::TakenFromAListing), None);
        }
    }
}
