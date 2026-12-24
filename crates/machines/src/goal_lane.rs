use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotStarted,
    Working,
    Ending,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Start,
    SetGoal,
    Read,
    End,
    LaneGone,
    RunClosed,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "goal_lane";
    const INITIAL: Self = S::NotStarted;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotStarted, E::Start, S::Working),
        (S::Working, E::SetGoal, S::Working),
        (S::Working, E::Read, S::Working),
        (S::Working, E::End, S::Ending),
        (S::Working, E::RunClosed, S::Ended),
        (S::Ending, E::Read, S::Ending),
        (S::Ending, E::LaneGone, S::Ended),
        (S::Ending, E::RunClosed, S::Ended),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_new_goal_or_a_reading_never_stops_the_lane() {
        for event in [Event::SetGoal, Event::Read] {
            assert_eq!(State::Working.on(event), Some(State::Working), "{event}");
        }
    }

    #[test]
    fn an_ended_goal_lane_never_works_again_and_waits_for_its_unit_in_flight_first() {
        assert_eq!(State::Working.on(Event::End), Some(State::Ending));
        for event in Event::iter() {
            assert_ne!(State::Ending.on(event), Some(State::Working), "{event}");
        }
        assert!(State::Ended.is_final());
    }

    #[test]
    fn a_closed_run_leaves_no_goal_lane_open() {
        for state in [State::Working, State::Ending] {
            assert_eq!(state.on(Event::RunClosed), Some(State::Ended), "{state}");
        }
    }
}
