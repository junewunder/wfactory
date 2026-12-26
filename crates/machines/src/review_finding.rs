use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    ClaimedFixed,
    Disputed,
    Settled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SessionClaimsFixed,
    SessionDisputes,
    ReviewSettles,
    ReviewReopens,
    ReviewLeavesClaim,
    PersonSettles,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "review_finding";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::SessionClaimsFixed, S::ClaimedFixed),
        (S::Open, E::SessionDisputes, S::Disputed),
        (S::Open, E::ReviewSettles, S::Settled),
        (S::Open, E::ReviewReopens, S::Open),
        (S::Open, E::PersonSettles, S::Settled),
        (S::ClaimedFixed, E::SessionClaimsFixed, S::ClaimedFixed),
        (S::ClaimedFixed, E::SessionDisputes, S::Disputed),
        (S::ClaimedFixed, E::ReviewSettles, S::Settled),
        (S::ClaimedFixed, E::ReviewReopens, S::Open),
        (S::ClaimedFixed, E::ReviewLeavesClaim, S::ClaimedFixed),
        (S::ClaimedFixed, E::PersonSettles, S::Settled),
        (S::Disputed, E::SessionClaimsFixed, S::ClaimedFixed),
        (S::Disputed, E::SessionDisputes, S::Disputed),
        (S::Disputed, E::ReviewSettles, S::Settled),
        (S::Disputed, E::ReviewReopens, S::Open),
        (S::Disputed, E::ReviewLeavesClaim, S::Disputed),
        (S::Disputed, E::PersonSettles, S::Settled),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn nothing_a_session_does_settles_a_finding() {
        for state in State::iter() {
            for event in [Event::SessionClaimsFixed, Event::SessionDisputes] {
                assert_ne!(state.on(event), Some(State::Settled), "{state} on {event}");
            }
        }
    }

    #[test]
    fn a_review_and_a_person_can_settle_a_finding_wherever_it_stands() {
        for state in State::iter().filter(|state| *state != State::Settled) {
            for event in [Event::ReviewSettles, Event::PersonSettles] {
                assert_eq!(state.on(event), Some(State::Settled), "{state} on {event}");
            }
            assert_eq!(state.on(Event::ReviewReopens), Some(State::Open), "{state}");
        }
    }

    #[test]
    fn a_review_that_leaves_a_claim_changes_no_state_and_needs_a_claim() {
        for state in State::iter() {
            let claimed = matches!(state, State::ClaimedFixed | State::Disputed);
            assert_eq!(
                state.on(Event::ReviewLeavesClaim),
                claimed.then_some(state),
                "{state}"
            );
        }
    }

    #[test]
    fn a_settled_finding_stays_settled() {
        assert!(State::Settled.is_final());
    }
}
