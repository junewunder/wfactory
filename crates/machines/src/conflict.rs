use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Waiting,
    Settling,
    Settled,
    LeftToItsLane,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Start,
    BothSidesKept,
    NotSettled,
    Interrupted,
    ConflictsAgain,
    TooManyTries,
    HeadGone,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "conflict";
    const INITIAL: Self = S::Waiting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Waiting, E::Start, S::Settling),
        (S::Waiting, E::NotSettled, S::LeftToItsLane),
        (S::Waiting, E::TooManyTries, S::LeftToItsLane),
        (S::Waiting, E::HeadGone, S::Gone),
        (S::Settling, E::BothSidesKept, S::Settled),
        (S::Settling, E::NotSettled, S::LeftToItsLane),
        (S::Settling, E::Interrupted, S::Waiting),
        (S::Settled, E::ConflictsAgain, S::Waiting),
        (S::Settled, E::HeadGone, S::Gone),
        (S::LeftToItsLane, E::HeadGone, S::Gone),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_a_conflict_whose_both_sides_were_kept_is_settled() {
        for (from, event, to) in State::TABLE {
            assert_eq!(
                *to == State::Settled,
                *event == Event::BothSidesKept,
                "{from} on {event}"
            );
        }
    }

    #[test]
    fn what_was_left_to_its_lane_is_not_taken_back_at_the_same_head() {
        for (from, event, to) in State::TABLE {
            if *from == State::LeftToItsLane {
                assert_eq!((*event, *to), (Event::HeadGone, State::Gone));
            }
        }
    }
}
