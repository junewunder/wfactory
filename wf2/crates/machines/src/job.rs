use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Launching,
    Running,
    Stopping,
    Exited,
    Stopped,
    Killed,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Started,
    Exited,
    Stop,
    Gone,
    Oom,
    Vanished,
    LaunchFailed,
    LaunchTimedOut,
    Unknown,
}

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "job";

    fn initial() -> Self {
        State::Launching
    }

    fn on(self, event: Event) -> Option<Self> {
        match (self, event) {
            (State::Launching, Event::Started) => Some(State::Running),
            (State::Launching | State::Running, Event::Exited) => Some(State::Exited),
            (State::Launching | State::Running, Event::Stop) => Some(State::Stopping),
            (State::Launching | State::Running, Event::Oom) => Some(State::Killed),
            (State::Launching, Event::LaunchFailed | Event::LaunchTimedOut) => Some(State::Lost),
            (State::Running, Event::Vanished) => Some(State::Lost),
            (State::Stopping, Event::Gone) => Some(State::Stopped),
            (State::Launching, Event::Unknown) => Some(State::Launching),
            (State::Running, Event::Unknown) => Some(State::Running),
            (State::Stopping, Event::Unknown) => Some(State::Stopping),
            (State::Launching, Event::Gone | Event::Vanished) => None,
            (
                State::Running,
                Event::Started | Event::Gone | Event::LaunchFailed | Event::LaunchTimedOut,
            ) => None,
            (
                State::Stopping,
                Event::Started
                | Event::Exited
                | Event::Stop
                | Event::Oom
                | Event::Vanished
                | Event::LaunchFailed
                | Event::LaunchTimedOut,
            ) => None,
            (State::Exited | State::Stopped | State::Killed | State::Lost, _) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    const TABLE: [(&str, &str, &str); 14] = [
        ("launching", "started", "running"),
        ("launching", "exited", "exited"),
        ("launching", "stop", "stopping"),
        ("launching", "oom", "killed"),
        ("launching", "launch_failed", "lost"),
        ("launching", "launch_timed_out", "lost"),
        ("launching", "unknown", "launching"),
        ("running", "exited", "exited"),
        ("running", "stop", "stopping"),
        ("running", "oom", "killed"),
        ("running", "vanished", "lost"),
        ("running", "unknown", "running"),
        ("stopping", "gone", "stopped"),
        ("stopping", "unknown", "stopping"),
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
    fn a_job_that_cannot_be_asked_about_stays_where_it_is() {
        for state in [State::Launching, State::Running, State::Stopping] {
            assert_eq!(state.on(Event::Unknown), Some(state));
        }
    }

    #[test]
    fn a_launching_job_is_never_taken_for_vanished() {
        assert_eq!(State::Launching.on(Event::Vanished), None);
    }
}
