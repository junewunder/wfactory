use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotAsked,
    Looking,
    Waiting,
    Told,
    Quiet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Ask,
    FindNews,
    FindNone,
    Fail,
    Tell,
    Drop,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "pull_request_news";
    const INITIAL: Self = S::NotAsked;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotAsked, E::Ask, S::Looking),
        (S::Looking, E::Ask, S::Looking),
        (S::Looking, E::FindNews, S::Waiting),
        (S::Looking, E::FindNone, S::Quiet),
        (S::Looking, E::Fail, S::Quiet),
        (S::Waiting, E::Ask, S::Looking),
        (S::Waiting, E::Tell, S::Told),
        (S::Waiting, E::Drop, S::Quiet),
        (S::Told, E::Ask, S::Looking),
        (S::Quiet, E::Ask, S::Looking),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn only_news_that_waits_is_told_and_only_once_for_each_time_it_was_asked_for() {
        for state in State::iter() {
            let told = state.on(Event::Tell);
            assert_eq!(told.is_some(), state == State::Waiting, "{state}");
        }
        assert_eq!(State::Waiting.on(Event::Tell), Some(State::Told));
    }

    #[test]
    fn a_session_that_opens_again_asks_again_whatever_became_of_the_last_look() {
        for state in State::iter() {
            assert_eq!(state.on(Event::Ask), Some(State::Looking), "{state}");
        }
    }
}
