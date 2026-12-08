use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Queued,
    Claimed,
    Done,
    Stuck,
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
    Drop,
}

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "task";

    fn initial() -> Self {
        State::Queued
    }

    fn on(self, event: Event) -> Option<Self> {
        match (self, event) {
            (State::Queued, Event::Claim) => Some(State::Claimed),
            (State::Queued, Event::Drop) => Some(State::Dropped),
            (State::Claimed, Event::Renew) => Some(State::Claimed),
            (State::Claimed, Event::Finish) => Some(State::Done),
            (State::Claimed, Event::Release) => Some(State::Queued),
            (State::Claimed, Event::Expire) => Some(State::Queued),
            (State::Claimed, Event::Escalate) => Some(State::Stuck),
            (State::Stuck, Event::Requeue) => Some(State::Queued),
            (State::Stuck, Event::Drop) => Some(State::Dropped),
            (
                State::Queued,
                Event::Renew
                | Event::Finish
                | Event::Release
                | Event::Expire
                | Event::Escalate
                | Event::Requeue,
            ) => None,
            (State::Claimed, Event::Claim | Event::Requeue | Event::Drop) => None,
            (
                State::Stuck,
                Event::Claim
                | Event::Renew
                | Event::Finish
                | Event::Release
                | Event::Expire
                | Event::Escalate,
            ) => None,
            (State::Done | State::Dropped, _) => None,
        }
    }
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
    use std::collections::BTreeSet;
    use std::str::FromStr;

    use strum::IntoEnumIterator;

    use super::{Event, State, after_handback};
    use crate::Machine;

    const TABLE: [(&str, &str, &str); 9] = [
        ("queued", "claim", "claimed"),
        ("queued", "drop", "dropped"),
        ("claimed", "renew", "claimed"),
        ("claimed", "finish", "done"),
        ("claimed", "release", "queued"),
        ("claimed", "expire", "queued"),
        ("claimed", "escalate", "stuck"),
        ("stuck", "requeue", "queued"),
        ("stuck", "drop", "dropped"),
    ];

    #[test]
    fn every_state_and_event_pair_matches_the_table() {
        let expected: BTreeSet<(String, String, String)> = TABLE
            .iter()
            .map(|(from, event, to)| (from.to_string(), event.to_string(), to.to_string()))
            .collect();
        let mut actual = BTreeSet::new();
        for state in State::iter() {
            for event in Event::iter() {
                if let Some(to) = state.on(event) {
                    actual.insert((state.to_string(), event.to_string(), to.to_string()));
                }
            }
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn the_task_starts_queued() {
        assert_eq!(State::initial(), State::Queued);
    }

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
