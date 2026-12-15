use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Absent,
    Building,
    Published,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Claim,
    Publish,
    Fail,
    BuilderLost,
    Prune,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "entry";
    const INITIAL: Self = S::Absent;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Absent, E::Claim, S::Building),
        (S::Building, E::Publish, S::Published),
        (S::Building, E::Fail, S::Absent),
        (S::Building, E::BuilderLost, S::Absent),
        (S::Published, E::Prune, S::Absent),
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
        assert_eq!(Event::BuilderLost.to_string(), "builder_lost");
    }

    #[test]
    fn only_a_builder_publishes_and_a_published_entry_is_never_built_again_until_pruned() {
        assert_eq!(State::Absent.on(Event::Publish), None);
        assert_eq!(State::Published.on(Event::Claim), None);
        assert_eq!(State::Published.on(Event::Publish), None);
        assert_eq!(State::Building.on(Event::Claim), None);
        assert_eq!(State::Building.on(Event::Publish), Some(State::Published));
    }

    #[test]
    fn a_build_that_fails_or_loses_its_builder_leaves_the_key_absent_to_be_claimed_again() {
        for event in [Event::Fail, Event::BuilderLost] {
            assert_eq!(State::Building.on(event), Some(State::Absent));
        }
        assert_eq!(State::Absent.on(Event::Claim), Some(State::Building));
    }

    #[test]
    fn only_a_published_entry_is_pruned_and_no_state_is_final() {
        assert_eq!(State::Published.on(Event::Prune), Some(State::Absent));
        assert_eq!(State::Building.on(Event::Prune), None);
        for state in State::iter() {
            assert!(!state.is_final(), "{state}");
        }
    }

    #[test]
    fn an_entry_has_three_states_and_five_arrows_whoever_writes_it_and_whatever_its_scratch_folder_holds()
     {
        assert_eq!(State::iter().count(), 3);
        assert_eq!(<State as Machine>::TABLE.len(), 5);
    }

    #[test]
    fn a_writer_gone_without_committing_hands_the_key_straight_to_the_next_claim() {
        let mut state = State::INITIAL;
        for event in [
            Event::Claim,
            Event::BuilderLost,
            Event::Claim,
            Event::Fail,
            Event::Claim,
            Event::Publish,
        ] {
            state = State::on(state, event).unwrap();
        }
        assert_eq!(state, State::Published);
    }
}
