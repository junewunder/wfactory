use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NoneWaits,
    Waits,
    WaitsForSettling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    WaitAlone,
    WaitForSettling,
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
        (S::NoneWaits, E::WaitForSettling, S::WaitsForSettling),
        (S::Waits, E::WaitForSettling, S::WaitsForSettling),
        (S::WaitsForSettling, E::WaitForSettling, S::WaitsForSettling),
        (S::WaitsForSettling, E::WaitAlone, S::Waits),
        (S::WaitsForSettling, E::Over, S::NoneWaits),
        (S::WaitsForSettling, E::LanderEnded, S::NoneWaits),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn one_wait_may_make_way_for_another_and_every_wait_ends() {
        let begins = [
            (Event::WaitAlone, State::Waits),
            (Event::WaitForSettling, State::WaitsForSettling),
        ];
        for (event, waits) in begins {
            assert_eq!(State::INITIAL.on(event), Some(waits));
            for (next, then) in begins {
                assert_eq!(waits.on(next), Some(then));
            }
            for ends in [Event::Over, Event::LanderEnded] {
                assert_eq!(waits.on(ends), Some(State::NoneWaits));
                assert_eq!(State::NoneWaits.on(ends), None);
            }
        }
    }
}
