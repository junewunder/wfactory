use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Working,
    BrokeOnce,
    BrokeTwice,
    BrokeThreeTimes,
    BrokeFourTimes,
    LeftOut,
    TriedAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Break,
    Work,
    TimeIsUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "guard_standing";
    const INITIAL: Self = S::Working;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Working, E::Break, S::BrokeOnce),
        (S::BrokeOnce, E::Break, S::BrokeTwice),
        (S::BrokeOnce, E::Work, S::Working),
        (S::BrokeTwice, E::Break, S::BrokeThreeTimes),
        (S::BrokeTwice, E::Work, S::Working),
        (S::BrokeThreeTimes, E::Break, S::BrokeFourTimes),
        (S::BrokeThreeTimes, E::Work, S::Working),
        (S::BrokeFourTimes, E::Break, S::LeftOut),
        (S::BrokeFourTimes, E::Work, S::Working),
        (S::LeftOut, E::TimeIsUp, S::TriedAgain),
        (S::TriedAgain, E::Break, S::LeftOut),
        (S::TriedAgain, E::Work, S::Working),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    fn after(events: &[Event]) -> State {
        events
            .iter()
            .fold(State::INITIAL, |state, event| step(state, *event).unwrap())
    }

    #[test]
    fn only_five_breaks_in_a_row_leave_a_guard_out() {
        use Event::{Break, Work};
        assert_eq!(
            after(&[Break, Break, Break, Break, Work, Break, Break, Break, Break]),
            State::BrokeFourTimes
        );
        assert_eq!(after(&[Break; 5]), State::LeftOut);
    }

    #[test]
    fn a_guard_left_out_comes_back_only_by_time_and_one_more_break_leaves_it_out_again() {
        for early in [Event::Break, Event::Work] {
            step(State::LeftOut, early).unwrap_err();
        }
        let tried = step(State::LeftOut, Event::TimeIsUp).unwrap();
        assert_eq!(step(tried, Event::Break), Ok(State::LeftOut));
        assert_eq!(step(tried, Event::Work), Ok(State::Working));
    }
}
