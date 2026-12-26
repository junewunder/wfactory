use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Asked,
    Running,
    Ended,
    Declined,
    Withdrawn,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SayYes,
    SayNo,
    Withdraw,
    NobodyAnswered,
    Exit,
    EndWithoutResult,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "person_command";
    const INITIAL: Self = S::Asked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Asked, E::SayYes, S::Running),
        (S::Asked, E::SayNo, S::Declined),
        (S::Asked, E::Withdraw, S::Withdrawn),
        (S::Asked, E::NobodyAnswered, S::Expired),
        (S::Running, E::Exit, S::Ended),
        (S::Running, E::EndWithoutResult, S::Ended),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_command_runs_only_after_a_persons_yes_and_once() {
        for state in State::iter() {
            for event in Event::iter() {
                assert_eq!(
                    state.on(event) == Some(State::Running),
                    (state, event) == (State::Asked, Event::SayYes),
                    "{state} {event}"
                );
            }
        }
    }

    #[test]
    fn a_command_under_way_can_only_end_and_is_not_taken_back() {
        for event in Event::iter() {
            let to = State::Running.on(event);
            assert!(to.is_none_or(|to| to == State::Ended), "{event}");
        }
        assert_eq!(
            State::Running.on(Event::EndWithoutResult),
            Some(State::Ended)
        );
    }

    #[test]
    fn a_request_is_settled_for_good_however_it_is_settled() {
        for state in State::iter() {
            let waits = [State::Asked, State::Running].contains(&state);
            assert_eq!(state.is_final(), !waits, "{state}");
        }
    }
}
