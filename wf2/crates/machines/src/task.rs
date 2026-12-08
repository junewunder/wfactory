use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Queued,
    Claimed,
    Done,
    Stuck,
    Parked,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Claim,
    Renew,
    Finish,
    Release,
    Expire,
    Escalate,
    Requeue,
    Park,
    Unpark,
    Drop,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "task";
    const INITIAL: Self = S::Queued;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Queued, E::Claim, S::Claimed),
        (S::Queued, E::Park, S::Parked),
        (S::Queued, E::Drop, S::Dropped),
        (S::Claimed, E::Renew, S::Claimed),
        (S::Claimed, E::Finish, S::Done),
        (S::Claimed, E::Release, S::Queued),
        (S::Claimed, E::Expire, S::Queued),
        (S::Claimed, E::Escalate, S::Stuck),
        (S::Stuck, E::Requeue, S::Queued),
        (S::Stuck, E::Park, S::Parked),
        (S::Stuck, E::Drop, S::Dropped),
        (S::Parked, E::Unpark, S::Queued),
        (S::Parked, E::Drop, S::Dropped),
    ];
}

pub fn after_handback(attempt: u32, max_attempts: u32) -> Event {
    if attempt >= max_attempts {
        Event::Escalate
    } else {
        Event::Release
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use strum::IntoEnumIterator;

    use super::{Event, State, after_handback};

    #[test]
    fn states_and_events_parse_back_from_snake_case() {
        for state in State::iter() {
            assert_eq!(State::from_str(&state.to_string()).unwrap(), state);
        }
        for event in Event::iter() {
            assert_eq!(Event::from_str(&event.to_string()).unwrap(), event);
        }
        assert!(State::from_str("Queued").is_err());
    }

    #[test]
    fn a_handback_escalates_once_the_attempts_are_used_up() {
        assert_eq!(after_handback(1, 3), Event::Release);
        assert_eq!(after_handback(2, 3), Event::Release);
        assert_eq!(after_handback(3, 3), Event::Escalate);
        assert_eq!(after_handback(4, 3), Event::Escalate);
    }
}
