use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotParked,
    Parked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Park,
    Unpark,
    TimeIsUp,
    GetsAUnit,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "parked_issue";
    const INITIAL: Self = S::NotParked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotParked, E::Park, S::Parked),
        (S::Parked, E::Park, S::Parked),
        (S::Parked, E::Unpark, S::NotParked),
        (S::Parked, E::TimeIsUp, S::NotParked),
        (S::Parked, E::GetsAUnit, S::NotParked),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_parked_issue_can_be_parked_anew_and_comes_back_by_hand_by_time_or_with_a_unit() {
        assert_eq!(State::Parked.on(Event::Park), Some(State::Parked));
        for event in [Event::Unpark, Event::TimeIsUp, Event::GetsAUnit] {
            assert_eq!(State::Parked.on(event), Some(State::NotParked));
            assert_eq!(State::NotParked.on(event), None);
        }
    }
}
