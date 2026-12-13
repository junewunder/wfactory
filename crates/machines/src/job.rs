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
    PastItsLimit,
    Unknown,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "job";
    const INITIAL: Self = S::Launching;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Launching, E::Started, S::Running),
        (S::Launching, E::Exited, S::Exited),
        (S::Launching, E::Stop, S::Stopping),
        (S::Launching, E::Oom, S::Killed),
        (S::Launching, E::LaunchFailed, S::Lost),
        (S::Launching, E::LaunchTimedOut, S::Lost),
        (S::Launching, E::PastItsLimit, S::Stopped),
        (S::Launching, E::Unknown, S::Launching),
        (S::Running, E::Exited, S::Exited),
        (S::Running, E::Stop, S::Stopping),
        (S::Running, E::Oom, S::Killed),
        (S::Running, E::Vanished, S::Lost),
        (S::Running, E::PastItsLimit, S::Stopped),
        (S::Running, E::Unknown, S::Running),
        (S::Stopping, E::Gone, S::Stopped),
        (S::Stopping, E::Unknown, S::Stopping),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_job_that_cannot_be_asked_about_stays_where_it_is() {
        for state in [State::Launching, State::Running, State::Stopping] {
            assert_eq!(state.on(Event::Unknown), Some(state));
        }
    }

    #[test]
    fn a_job_the_os_stopped_at_its_limit_is_stopped_unless_already_stopping() {
        for state in [State::Launching, State::Running] {
            assert_eq!(state.on(Event::PastItsLimit), Some(State::Stopped));
        }
        assert_eq!(State::Stopping.on(Event::PastItsLimit), None);
    }

    #[test]
    fn a_launching_job_is_never_taken_for_vanished() {
        assert_eq!(State::Launching.on(Event::Vanished), None);
    }
}
