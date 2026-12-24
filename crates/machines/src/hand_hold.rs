use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotHeld,
    Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Hold,
    GoOn,
    TimeIsUp,
    RunEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "hand_hold";
    const INITIAL: Self = S::NotHeld;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotHeld, E::Hold, S::Held),
        (S::Held, E::Hold, S::Held),
        (S::Held, E::GoOn, S::NotHeld),
        (S::Held, E::TimeIsUp, S::NotHeld),
        (S::Held, E::RunEnded, S::NotHeld),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_hold_begins_a_hold_and_every_other_event_ends_one() {
        for event in Event::iter() {
            let begins = event == Event::Hold;
            assert_eq!(
                State::NotHeld.on(event),
                begins.then_some(State::Held),
                "{event}"
            );
            let after = if begins { State::Held } else { State::NotHeld };
            assert_eq!(State::Held.on(event), Some(after), "{event}");
        }
    }
}
