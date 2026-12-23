use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    OnTheNewBuild,
    Stopped,
    Shut,
    Interrupted,
    Installed,
    Swapped,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Stop,
    GoOn,
    Shut,
    OpenAgain,
    FindShut,
    Install,
    Swap,
    FindSwapped,
    Start,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "move_back";
    const INITIAL: Self = S::OnTheNewBuild;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::OnTheNewBuild, E::Stop, S::Stopped),
        (S::OnTheNewBuild, E::FindShut, S::Interrupted),
        (S::OnTheNewBuild, E::FindSwapped, S::Swapped),
        (S::Stopped, E::GoOn, S::OnTheNewBuild),
        (S::Stopped, E::Shut, S::Shut),
        (S::Shut, E::OpenAgain, S::Stopped),
        (S::Shut, E::Install, S::Installed),
        (S::Interrupted, E::Install, S::Installed),
        (S::Installed, E::Swap, S::Swapped),
        (S::Swapped, E::Start, S::Back),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_store_is_swapped_only_once_it_is_shut_and_the_old_keeper_is_installed() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Swap).is_some(),
                state == State::Installed,
                "{state}"
            );
            assert_eq!(
                state.on(Event::Install).is_some(),
                matches!(state, State::Shut | State::Interrupted),
                "{state}"
            );
        }
    }

    #[test]
    fn only_a_move_that_shut_the_store_itself_opens_it_again() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::OpenAgain).is_some(),
                state == State::Shut,
                "{state}"
            );
        }
    }
}
