use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Taken,
    WaitingBesideOtherScopes,
    WaitingAlone,
    Rebasing,
    Checking,
    Pushing,
    Landed,
    Refused,
    PutBack,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    UnitScope,
    SharedScope,
    BranchHeld,
    Conflict,
    RebasedOntoWhatItsChecksRead,
    RebasedAroundWhatItsChecksRead,
    Passed,
    Failed,
    FailsAtTheTipToo,
    NoVerdict,
    StackSplits,
    Pushed,
    Moved,
    KeptMoving,
    Recall,
    Lost,
    Broke,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "landing";
    const INITIAL: Self = S::Taken;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Taken, E::UnitScope, S::WaitingBesideOtherScopes),
        (S::Taken, E::SharedScope, S::WaitingAlone),
        (S::WaitingBesideOtherScopes, E::BranchHeld, S::Rebasing),
        (S::WaitingBesideOtherScopes, E::Recall, S::Stopped),
        (S::WaitingBesideOtherScopes, E::Lost, S::Stopped),
        (S::WaitingBesideOtherScopes, E::Broke, S::PutBack),
        (S::WaitingAlone, E::BranchHeld, S::Rebasing),
        (S::WaitingAlone, E::Recall, S::Stopped),
        (S::WaitingAlone, E::Lost, S::Stopped),
        (S::WaitingAlone, E::Broke, S::PutBack),
        (S::Rebasing, E::Conflict, S::Refused),
        (S::Rebasing, E::RebasedOntoWhatItsChecksRead, S::Checking),
        (S::Rebasing, E::RebasedAroundWhatItsChecksRead, S::Pushing),
        (S::Rebasing, E::StackSplits, S::PutBack),
        (S::Rebasing, E::Recall, S::Stopped),
        (S::Rebasing, E::Lost, S::Stopped),
        (S::Rebasing, E::Broke, S::PutBack),
        (S::Checking, E::Passed, S::Pushing),
        (S::Checking, E::Failed, S::Refused),
        (S::Checking, E::FailsAtTheTipToo, S::PutBack),
        (S::Checking, E::NoVerdict, S::PutBack),
        (S::Checking, E::StackSplits, S::PutBack),
        (S::Checking, E::Recall, S::Stopped),
        (S::Checking, E::Lost, S::Stopped),
        (S::Checking, E::Broke, S::PutBack),
        (S::Pushing, E::Pushed, S::Landed),
        (S::Pushing, E::Moved, S::Rebasing),
        (S::Pushing, E::KeptMoving, S::PutBack),
        (S::Pushing, E::Recall, S::Stopped),
        (S::Pushing, E::Lost, S::Stopped),
        (S::Pushing, E::Broke, S::PutBack),
    ];
}

pub fn after_rebase(touched_what_its_checks_read: bool, nothing_left_to_check: bool) -> Event {
    if nothing_left_to_check && !touched_what_its_checks_read {
        Event::RebasedAroundWhatItsChecksRead
    } else {
        Event::RebasedOntoWhatItsChecksRead
    }
}

pub fn holds_the_branch(state: State) -> bool {
    matches!(state, S::Rebasing | S::Checking | S::Pushing)
}

#[cfg(test)]
mod tests {
    use super::{Event, State, after_rebase, holds_the_branch};
    use crate::Machine;

    #[test]
    fn a_unit_scope_waits_beside_other_scopes_and_the_shared_scope_waits_alone() {
        assert_eq!(
            State::Taken.on(Event::UnitScope),
            Some(State::WaitingBesideOtherScopes)
        );
        assert_eq!(
            State::Taken.on(Event::SharedScope),
            Some(State::WaitingAlone)
        );
    }

    #[test]
    fn the_first_rebase_of_a_landing_always_runs_its_checks() {
        assert_eq!(
            after_rebase(false, false),
            Event::RebasedOntoWhatItsChecksRead
        );
        assert_eq!(
            after_rebase(true, false),
            Event::RebasedOntoWhatItsChecksRead
        );
    }

    #[test]
    fn a_lost_push_race_costs_a_rebase_not_a_rerun_unless_the_rebase_touched_what_its_checks_read()
    {
        assert_eq!(
            after_rebase(false, true),
            Event::RebasedAroundWhatItsChecksRead
        );
        assert_eq!(
            after_rebase(true, true),
            Event::RebasedOntoWhatItsChecksRead
        );
        assert_eq!(State::Pushing.on(Event::Moved), Some(State::Rebasing));
    }

    #[test]
    fn the_branch_is_held_from_the_first_rebase_until_the_landing_ends() {
        for state in [State::Rebasing, State::Checking, State::Pushing] {
            assert!(holds_the_branch(state));
        }
        for state in [
            State::Taken,
            State::WaitingBesideOtherScopes,
            State::WaitingAlone,
            State::Landed,
            State::Refused,
            State::PutBack,
            State::Stopped,
        ] {
            assert!(!holds_the_branch(state));
            assert_eq!(
                state.is_final(),
                !matches!(
                    state,
                    State::Taken | State::WaitingBesideOtherScopes | State::WaitingAlone
                )
            );
        }
    }

    #[test]
    fn a_stack_that_fails_is_put_back_to_be_split_and_never_refused() {
        for state in [State::Rebasing, State::Checking] {
            assert_eq!(state.on(Event::StackSplits), Some(State::PutBack));
        }
        assert_eq!(State::Pushing.on(Event::StackSplits), None);
    }

    #[test]
    fn a_push_that_landed_is_never_stopped() {
        assert_eq!(State::Landed.on(Event::Recall), None);
        assert_eq!(State::Landed.on(Event::Lost), None);
    }

    #[test]
    fn a_landing_whose_unit_is_no_longer_its_own_stops_wherever_it_was() {
        for state in [
            State::WaitingBesideOtherScopes,
            State::WaitingAlone,
            State::Rebasing,
            State::Checking,
            State::Pushing,
        ] {
            assert_eq!(state.on(Event::Lost), Some(State::Stopped), "{state}");
        }
    }

    #[test]
    fn a_landing_that_breaks_while_it_waits_for_the_branch_is_put_back() {
        for state in [State::WaitingBesideOtherScopes, State::WaitingAlone] {
            assert_eq!(state.on(Event::Broke), Some(State::PutBack), "{state}");
        }
    }
}
