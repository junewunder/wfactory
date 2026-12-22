use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Kept,
    DownUntilRetry,
    Retrying,
    DownUntilUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    DiedFast,
    BuildUnread,
    Retry,
    Outlived,
    Up,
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
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_seat_whose_build_was_unread_comes_back_only_by_up() {
        for event in Event::iter() {
            let to = (event == Event::Up).then_some(State::Kept);
            assert_eq!(State::DownUntilUp.on(event), to, "{event}");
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
