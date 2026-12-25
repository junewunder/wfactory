use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NoneWaits,
    Waits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    WaitAlone,
    Over,
    LanderEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "company_wait";
    const INITIAL: Self = S::NoneWaits;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NoneWaits, E::WaitAlone, S::Waits),
        (S::Waits, E::WaitAlone, S::Waits),
        (S::Waits, E::Over, S::NoneWaits),
        (S::Waits, E::LanderEnded, S::NoneWaits),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_change_that_waits_may_make_way_for_another_and_every_wait_ends() {
        let waits = State::INITIAL.on(Event::WaitAlone).unwrap();
        assert_eq!(waits.on(Event::WaitAlone), Some(State::Waits));
        for ends in [Event::Over, Event::LanderEnded] {
            assert_eq!(waits.on(ends), Some(State::NoneWaits));
            assert_eq!(State::NoneWaits.on(ends), None);
        }
    }
}
