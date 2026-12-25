use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Answers,
    Slow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    LeaveCallsUnanswered,
    AnswerInTime,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "manager_watch";
    const INITIAL: Self = S::Answers;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Answers, E::LeaveCallsUnanswered, S::Slow),
        (S::Slow, E::AnswerInTime, S::Answers),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_slow_service_manager_is_recorded_once_until_it_answers_in_time() {
        assert_eq!(State::Slow.on(Event::LeaveCallsUnanswered), None);
        assert_eq!(State::Slow.on(Event::AnswerInTime), Some(State::Answers));
    }
}
