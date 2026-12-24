use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Building,
    Ready,
    Failed,
    NoToolchain,
    Withheld,
    HandedOver,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Built,
    BuildFailed,
    BuildAskedAgain,
    ToolchainMissing,
    CodeIsAStrangers,
    ServerTakesOver,
    ClientClosed,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "stand_in";
    const INITIAL: Self = S::Building;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Building, E::Built, S::Ready),
        (S::Building, E::BuildFailed, S::Failed),
        (S::Building, E::ToolchainMissing, S::NoToolchain),
        (S::Building, E::CodeIsAStrangers, S::Withheld),
        (S::Building, E::ClientClosed, S::Closed),
        (S::Failed, E::BuildAskedAgain, S::Building),
        (S::Failed, E::CodeIsAStrangers, S::Withheld),
        (S::Failed, E::ClientClosed, S::Closed),
        (S::NoToolchain, E::ClientClosed, S::Closed),
        (S::Withheld, E::ClientClosed, S::Closed),
        (S::Ready, E::ServerTakesOver, S::HandedOver),
        (S::Ready, E::CodeIsAStrangers, S::Withheld),
        (S::Ready, E::ClientClosed, S::Closed),
    ];
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn states_and_events_parse_back_from_snake_case() {
        for state in State::iter() {
            assert_eq!(State::from_str(&state.to_string()).unwrap(), state);
        }
        for event in Event::iter() {
            assert_eq!(Event::from_str(&event.to_string()).unwrap(), event);
        }
    }

    #[test]
    fn the_server_takes_over_only_once_a_build_is_done() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::ServerTakesOver),
                (state == State::Ready).then_some(State::HandedOver),
                "{state}"
            );
        }
    }

    #[test]
    fn a_failed_build_can_be_asked_for_again() {
        assert_eq!(
            State::Failed.on(Event::BuildAskedAgain),
            Some(State::Building)
        );
    }

    #[test]
    fn a_stand_in_with_no_toolchain_builds_nothing_and_answers_until_the_client_closes() {
        for event in Event::iter() {
            assert_eq!(
                State::NoToolchain.on(event),
                (event == Event::ClientClosed).then_some(State::Closed),
                "{event}"
            );
        }
    }

    #[test]
    fn a_strangers_code_is_withheld_before_every_build_and_start_until_the_client_closes() {
        for state in [State::Building, State::Failed, State::Ready] {
            assert_eq!(state.on(Event::CodeIsAStrangers), Some(State::Withheld));
        }
        for event in Event::iter() {
            assert_eq!(
                State::Withheld.on(event),
                (event == Event::ClientClosed).then_some(State::Closed),
                "{event}"
            );
        }
    }

    #[test]
    fn the_client_can_close_whenever_the_stand_in_still_answers() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::ClientClosed),
                (!state.is_final()).then_some(State::Closed),
                "{state}"
            );
        }
    }
}
