use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Idle,
    Building,
    InPlace,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Start,
    Answered,
    Fail,
    Lapse,
    CodeChanged,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "own_build";
    const INITIAL: Self = S::Idle;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Idle, E::Start, S::Building),
        (S::Building, E::Answered, S::InPlace),
        (S::Building, E::Fail, S::Failed),
        (S::Building, E::Lapse, S::Idle),
        (S::InPlace, E::CodeChanged, S::Idle),
        (S::Failed, E::CodeChanged, S::Idle),
        (S::Failed, E::Lapse, S::Idle),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_one_build_runs_and_only_one_that_answered_is_put_in_place() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Start),
                (state == State::Idle).then_some(State::Building),
                "{state}"
            );
            assert_eq!(
                state.on(Event::Answered),
                (state == State::Building).then_some(State::InPlace),
                "{state}"
            );
        }
    }

    #[test]
    fn a_failed_build_starts_again_only_after_the_code_changed_or_another_build_replaced_it() {
        let back: Vec<Event> = Event::iter()
            .filter(|event| State::Failed.on(*event).is_some())
            .collect();
        assert_eq!(back, [Event::Lapse, Event::CodeChanged]);
        for event in back {
            assert_eq!(State::Failed.on(event), Some(State::Idle));
        }
    }
}
