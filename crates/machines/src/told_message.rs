use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Untold,
    Waiting,
    InPrompt,
    Given,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Tell,
    Answer,
    Prompt,
    Read,
    NeverRead,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "told_message";
    const INITIAL: Self = S::Untold;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Untold, E::Tell, S::Waiting),
        (S::Waiting, E::Answer, S::Given),
        (S::Waiting, E::Prompt, S::InPrompt),
        (S::InPrompt, E::Read, S::Given),
        (S::InPrompt, E::NeverRead, S::Waiting),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_message_is_put_before_a_session_only_while_it_waits() {
        for event in [Event::Answer, Event::Prompt] {
            for state in State::iter() {
                assert_eq!(
                    state.on(event).is_some(),
                    state == State::Waiting,
                    "{state} {event}"
                );
            }
        }
    }

    #[test]
    fn a_given_message_is_done_and_only_a_prompt_nobody_read_gives_it_back() {
        assert!(State::Given.is_final());
        assert_eq!(State::InPrompt.on(Event::NeverRead), Some(State::Waiting));
        let back: Vec<State> = State::iter()
            .filter(|state| state.on(Event::NeverRead).is_some())
            .collect();
        assert_eq!(back, [State::InPrompt]);
    }
}
