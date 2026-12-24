use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Running,
    Overtaken,
    LeftRunning,
    Answered,
    GivenUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    BeginAnother,
    Answer,
    LeaveRunning,
    GiveUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "agent_call";
    const INITIAL: Self = S::Running;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Running, E::BeginAnother, S::Overtaken),
        (S::Running, E::Answer, S::Answered),
        (S::Running, E::LeaveRunning, S::LeftRunning),
        (S::Running, E::GiveUp, S::GivenUp),
        (S::Overtaken, E::Answer, S::Answered),
        (S::Overtaken, E::LeaveRunning, S::LeftRunning),
        (S::Overtaken, E::GiveUp, S::GivenUp),
        (S::LeftRunning, E::GiveUp, S::GivenUp),
    ];
}

impl State {
    pub fn surely_ran(self) -> bool {
        matches!(self, S::Running | S::Answered)
    }

    pub fn awaits_its_answer(self) -> bool {
        matches!(self, S::Running | S::Overtaken)
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_call_another_one_followed_is_in_doubt_until_its_answer_comes() {
        let overtaken = State::Running.on(Event::BeginAnother).unwrap();
        assert!(!overtaken.surely_ran());
        assert!(overtaken.on(Event::Answer).unwrap().surely_ran());
        assert!(!overtaken.on(Event::GiveUp).unwrap().surely_ran());
    }

    #[test]
    fn a_call_answered_while_its_command_runs_on_is_in_doubt_until_it_is_given_up() {
        for unanswered in [State::Running, State::Overtaken] {
            assert!(unanswered.awaits_its_answer());
            let left = unanswered.on(Event::LeaveRunning).unwrap();
            assert!(!left.awaits_its_answer() && !left.is_final() && !left.surely_ran());
            assert!(left.on(Event::Answer).is_none());
            assert_eq!(left.on(Event::GiveUp), Some(State::GivenUp));
        }
    }

    #[test]
    fn a_call_that_ended_never_runs_again() {
        assert!(State::Answered.is_final());
        assert!(State::GivenUp.is_final());
    }
}
