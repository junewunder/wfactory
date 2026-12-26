use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    Accepted,
    Declined,
    Later,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Accept,
    Decline,
    PutOff,
    TimeIsUp,
    CostDoubled,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "improvement";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::Accept, S::Accepted),
        (S::Open, E::Decline, S::Declined),
        (S::Open, E::PutOff, S::Later),
        (S::Later, E::TimeIsUp, S::Open),
        (S::Later, E::Accept, S::Accepted),
        (S::Later, E::Decline, S::Declined),
        (S::Later, E::PutOff, S::Later),
        (S::Declined, E::CostDoubled, S::Open),
        (S::Declined, E::Accept, S::Accepted),
        (S::Accepted, E::Decline, S::Declined),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_no_ends_only_when_the_cost_has_doubled_or_the_person_accepts_after_all() {
        assert_eq!(State::Declined.on(Event::CostDoubled), Some(State::Open));
        assert_eq!(State::Declined.on(Event::Accept), Some(State::Accepted));
        for event in [Event::TimeIsUp, Event::PutOff, Event::Decline] {
            assert_eq!(State::Declined.on(event), None, "{event}");
        }
    }

    #[test]
    fn what_was_put_off_comes_back_by_time_and_not_by_its_cost() {
        assert_eq!(State::Later.on(Event::TimeIsUp), Some(State::Open));
        assert_eq!(State::Later.on(Event::CostDoubled), None);
    }

    #[test]
    fn what_was_accepted_is_never_suggested_again_by_itself() {
        for event in [Event::TimeIsUp, Event::CostDoubled] {
            assert_eq!(State::Accepted.on(event), None, "{event}");
        }
    }
}
