use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Answering,
    Unsure,
    CannotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    NoVerdictOnAStack,
    NoVerdictOnTheBranch,
    Answered,
    LanderEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "stack_check";
    const INITIAL: Self = S::Answering;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Answering, E::NoVerdictOnAStack, S::Unsure),
        (S::Answering, E::NoVerdictOnTheBranch, S::CannotRun),
        (S::Unsure, E::NoVerdictOnTheBranch, S::CannotRun),
        (S::Unsure, E::Answered, S::Answering),
        (S::Unsure, E::LanderEnded, S::Answering),
        (S::CannotRun, E::NoVerdictOnTheBranch, S::CannotRun),
        (S::CannotRun, E::Answered, S::Answering),
        (S::CannotRun, E::LanderEnded, S::Answering),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_stack_without_a_verdict_is_doubted_once_and_never_blamed_on_the_machine() {
        assert_eq!(
            State::Answering.on(Event::NoVerdictOnAStack),
            Some(State::Unsure)
        );
        for state in [State::Unsure, State::CannotRun] {
            assert_eq!(state.on(Event::NoVerdictOnAStack), None, "{state}");
        }
    }

    #[test]
    fn only_the_branch_without_a_verdict_says_the_check_cannot_run_and_an_answer_ends_it() {
        for state in [State::Answering, State::Unsure, State::CannotRun] {
            assert_eq!(
                state.on(Event::NoVerdictOnTheBranch),
                Some(State::CannotRun)
            );
        }
        for ends in [Event::Answered, Event::LanderEnded] {
            assert_eq!(State::Unsure.on(ends), Some(State::Answering));
            assert_eq!(State::CannotRun.on(ends), Some(State::Answering));
        }
    }
}
