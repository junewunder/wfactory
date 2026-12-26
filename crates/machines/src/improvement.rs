use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    Accepted,
    Declined,
    Later,
    Worked,
    NoClearEffect,
    Worse,
    Kept,
    TakenOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Accept,
    Decline,
    PutOff,
    TimeIsUp,
    CostDoubled,
    Place,
    FoundWorked,
    FoundNoClearEffect,
    FoundWorse,
    Keep,
    TakeOut,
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
        (S::Accepted, E::Place, S::Accepted),
        (S::Accepted, E::FoundWorked, S::Worked),
        (S::Accepted, E::FoundNoClearEffect, S::NoClearEffect),
        (S::Accepted, E::FoundWorse, S::Worse),
        (S::Accepted, E::TakeOut, S::TakenOut),
        (S::Worked, E::Place, S::Accepted),
        (S::Worked, E::FoundWorked, S::Worked),
        (S::Worked, E::FoundNoClearEffect, S::NoClearEffect),
        (S::Worked, E::FoundWorse, S::Worse),
        (S::Worked, E::TakeOut, S::TakenOut),
        (S::NoClearEffect, E::Place, S::Accepted),
        (S::NoClearEffect, E::FoundWorked, S::Worked),
        (S::NoClearEffect, E::FoundNoClearEffect, S::NoClearEffect),
        (S::NoClearEffect, E::FoundWorse, S::Worse),
        (S::NoClearEffect, E::Keep, S::Kept),
        (S::NoClearEffect, E::TakeOut, S::TakenOut),
        (S::Worse, E::Place, S::Accepted),
        (S::Worse, E::FoundWorked, S::Worked),
        (S::Worse, E::FoundNoClearEffect, S::NoClearEffect),
        (S::Worse, E::FoundWorse, S::Worse),
        (S::Worse, E::Keep, S::Kept),
        (S::Worse, E::TakeOut, S::TakenOut),
        (S::Kept, E::Place, S::Accepted),
        (S::Kept, E::FoundWorked, S::Worked),
        (S::Kept, E::FoundNoClearEffect, S::NoClearEffect),
        (S::Kept, E::FoundWorse, S::Worse),
        (S::Kept, E::TakeOut, S::TakenOut),
        (S::TakenOut, E::Accept, S::Accepted),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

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

    #[test]
    fn only_what_showed_no_effect_or_did_harm_waits_for_a_keep() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Keep).is_some(),
                matches!(state, State::NoClearEffect | State::Worse),
                "{state}"
            );
        }
    }

    #[test]
    fn a_verdict_is_for_what_was_accepted_and_what_was_taken_out_gets_none() {
        for verdict in [
            Event::FoundWorked,
            Event::FoundNoClearEffect,
            Event::FoundWorse,
        ] {
            assert!(State::Accepted.on(verdict).is_some(), "{verdict}");
            for state in [State::Open, State::Declined, State::Later, State::TakenOut] {
                assert_eq!(state.on(verdict), None, "{state} {verdict}");
            }
        }
        assert_eq!(State::TakenOut.on(Event::Accept), Some(State::Accepted));
    }
}
