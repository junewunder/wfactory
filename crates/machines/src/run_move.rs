use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Settled,
    Moving,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Tell,
    Arrive,
    CallOff,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "run_move";
    const INITIAL: Self = S::Settled;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Settled, E::Tell, S::Moving),
        (S::Moving, E::Tell, S::Moving),
        (S::Moving, E::Arrive, S::Settled),
        (S::Moving, E::CallOff, S::Settled),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_run_told_to_move_moves_until_it_arrives_or_the_move_is_called_off() {
        let moving = State::INITIAL.on(Event::Tell).unwrap();
        assert_eq!(moving.on(Event::Tell), Some(State::Moving));
        for ends in [Event::Arrive, Event::CallOff] {
            assert_eq!(moving.on(ends), Some(State::Settled));
            assert_eq!(State::Settled.on(ends), None);
        }
    }
}
