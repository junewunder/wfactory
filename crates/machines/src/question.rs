use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    Answered,
    Withdrawn,
    Defaulted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Answer,
    Withdraw,
    NobodyAnswered,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "question";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::Answer, S::Answered),
        (S::Open, E::Withdraw, S::Withdrawn),
        (S::Open, E::NobodyAnswered, S::Defaulted),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_question_is_settled_once_and_silence_never_ends_as_an_answer() {
        for state in State::iter() {
            assert_eq!(state.is_final(), state != State::Open, "{state}");
        }
        assert_eq!(
            State::Open.on(Event::NobodyAnswered),
            Some(State::Defaulted)
        );
        for event in Event::iter() {
            assert_eq!(
                State::Open.on(event) == Some(State::Answered),
                event == Event::Answer,
                "{event}"
            );
        }
    }
}
