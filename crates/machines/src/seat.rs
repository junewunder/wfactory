use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Kept,
    DownUntilRetry,
    Retrying,
    DownUntilUp,
    Restarting,
    Returning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    DiedFast,
    BuildUnread,
    Retry,
    Outlived,
    Up,
    Restart,
    Start,
    Looked,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "seat";
    const INITIAL: Self = S::Kept;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Kept, E::DiedFast, S::DownUntilRetry),
        (S::Kept, E::BuildUnread, S::DownUntilUp),
        (S::DownUntilRetry, E::Retry, S::Retrying),
        (S::DownUntilRetry, E::Up, S::Kept),
        (S::Retrying, E::DiedFast, S::DownUntilRetry),
        (S::Retrying, E::BuildUnread, S::DownUntilUp),
        (S::Retrying, E::Outlived, S::Kept),
        (S::Retrying, E::Up, S::Kept),
        (S::DownUntilUp, E::Up, S::Kept),
        (S::Kept, E::Restart, S::Restarting),
        (S::DownUntilRetry, E::Restart, S::Restarting),
        (S::Retrying, E::Restart, S::Restarting),
        (S::DownUntilUp, E::Restart, S::Restarting),
        (S::Restarting, E::Restart, S::Restarting),
        (S::Returning, E::Restart, S::Restarting),
        (S::Restarting, E::Start, S::Returning),
        (S::Restarting, E::BuildUnread, S::DownUntilUp),
        (S::Returning, E::Looked, S::Kept),
        (S::Returning, E::DiedFast, S::DownUntilRetry),
        (S::Returning, E::BuildUnread, S::DownUntilUp),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_seat_whose_build_was_unread_comes_back_only_by_up_or_a_restart() {
        for event in Event::iter() {
            let to = match event {
                Event::Up => Some(State::Kept),
                Event::Restart => Some(State::Restarting),
                _ => None,
            };
            assert_eq!(State::DownUntilUp.on(event), to, "{event}");
        }
    }

    #[test]
    fn every_seat_can_be_restarted_and_is_kept_again_only_once_its_new_process_looked() {
        for state in State::iter() {
            assert_eq!(state.on(Event::Restart), Some(State::Restarting), "{state}");
            assert_eq!(
                state.on(Event::Looked).is_some(),
                state == State::Returning,
                "{state}"
            );
        }
        assert_eq!(State::Restarting.on(Event::Start), Some(State::Returning));
        for state in [State::Restarting, State::Returning] {
            for event in Event::iter().filter(|event| *event != Event::Looked) {
                assert_ne!(state.on(event), Some(State::Kept), "{state} on {event}");
            }
        }
    }

    #[test]
    fn only_a_seat_that_died_fast_is_retried_and_only_outliving_the_retry_or_up_ends_it() {
        for state in State::iter() {
            assert_eq!(
                state.on(Event::Retry).is_some(),
                state == State::DownUntilRetry,
                "{state}"
            );
        }
        let ends: Vec<Event> = Event::iter()
            .filter(|event| State::Retrying.on(*event) == Some(State::Kept))
            .collect();
        assert_eq!(ends, [Event::Outlived, Event::Up]);
    }
}
