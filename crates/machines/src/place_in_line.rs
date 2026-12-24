use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    InLine,
    Resting,
    HadItsTurn,
    GivenUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AskedAgain,
    CallerPaused,
    Admitted,
    Left,
    ProcessGone,
    StoppedAsking,
}

use Event as E;
use State as S;

impl State {
    pub fn holds_its_turn(self) -> bool {
        self == S::InLine
    }
}

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "place_in_line";
    const INITIAL: Self = S::InLine;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::InLine, E::AskedAgain, S::InLine),
        (S::InLine, E::CallerPaused, S::Resting),
        (S::InLine, E::Admitted, S::HadItsTurn),
        (S::InLine, E::Left, S::GivenUp),
        (S::InLine, E::ProcessGone, S::GivenUp),
        (S::InLine, E::StoppedAsking, S::GivenUp),
        (S::Resting, E::AskedAgain, S::InLine),
        (S::Resting, E::StoppedAsking, S::GivenUp),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn whoever_stops_asking_loses_the_place_whether_it_waited_or_rested() {
        for state in State::iter().filter(|state| !state.is_final()) {
            assert_eq!(state.on(Event::StoppedAsking), Some(State::GivenUp));
        }
    }

    #[test]
    fn a_resting_place_holds_nobody_back_and_has_its_turn_only_once_its_caller_asks_again() {
        assert!(!State::Resting.holds_its_turn());
        assert_eq!(State::Resting.on(Event::Admitted), None);
        let again = State::Resting.on(Event::AskedAgain).unwrap();
        assert!(again.holds_its_turn());
        assert_eq!(again.on(Event::Admitted), Some(State::HadItsTurn));
    }

    #[test]
    fn a_place_that_is_over_holds_nobody_back_and_hears_nothing_more() {
        for over in [State::HadItsTurn, State::GivenUp] {
            assert!(over.is_final() && !over.holds_its_turn());
            for event in Event::iter() {
                assert_eq!(over.on(event), None, "{over} on {event}");
            }
        }
    }
}
