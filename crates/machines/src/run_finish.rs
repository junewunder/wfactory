use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotAsked,
    Finishing,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Ask,
    NothingInFlight,
    TimeIsUp,
    CallOff,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "run_finish";
    const INITIAL: Self = S::NotAsked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotAsked, E::Ask, S::Finishing),
        (S::Finishing, E::Ask, S::Finishing),
        (S::Finishing, E::NothingInFlight, S::Finished),
        (S::Finishing, E::TimeIsUp, S::NotAsked),
        (S::Finishing, E::CallOff, S::NotAsked),
        (S::Finished, E::CallOff, S::NotAsked),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_run_finishes_only_when_asked_and_only_until_it_is_called_off() {
        assert_eq!(State::INITIAL.on(Event::NothingInFlight), None);
        let finishing = State::INITIAL.on(Event::Ask).unwrap();
        assert_eq!(finishing.on(Event::Ask), Some(State::Finishing));
        let finished = finishing.on(Event::NothingInFlight).unwrap();
        assert_eq!(finished.on(Event::Ask), None);
        assert_eq!(finished.on(Event::TimeIsUp), None);
        for asked in [finishing, finished] {
            assert_eq!(asked.on(Event::CallOff), Some(State::NotAsked));
        }
    }
}
