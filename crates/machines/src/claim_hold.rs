use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotHeld,
    HeldForQuiet,
    HeldForTheMove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Hold,
    GiveUp,
    BeginTheMove,
    LetGo,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "claim_hold";
    const INITIAL: Self = S::NotHeld;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotHeld, E::Hold, S::HeldForQuiet),
        (S::HeldForQuiet, E::GiveUp, S::NotHeld),
        (S::HeldForQuiet, E::BeginTheMove, S::HeldForTheMove),
        (S::HeldForTheMove, E::LetGo, S::NotHeld),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_move_begins_only_under_a_hold_and_every_hold_has_a_way_to_end() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::BeginTheMove).is_some(),
                state == State::HeldForQuiet,
                "{state}"
            );
            let ends = [Event::GiveUp, Event::LetGo]
                .into_iter()
                .any(|event| state.on(event) == Some(State::NotHeld));
            assert_eq!(ends, state != State::NotHeld, "{state}");
        }
    }
}
