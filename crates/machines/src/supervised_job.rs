use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Starting,
    Running,
    Stopping,
    PastItsLimit,
    PastItsMemoryCap,
    Ended,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Run,
    CannotRun,
    Stop,
    PassLimit,
    PassMemoryCap,
    End,
    Forget,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "supervised_job";
    const INITIAL: Self = S::Starting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Starting, E::Run, S::Running),
        (S::Starting, E::CannotRun, S::Gone),
        (S::Running, E::Stop, S::Stopping),
        (S::Running, E::PassLimit, S::PastItsLimit),
        (S::Running, E::PassMemoryCap, S::PastItsMemoryCap),
        (S::Running, E::End, S::Ended),
        (S::Stopping, E::End, S::Ended),
        (S::PastItsLimit, E::End, S::Ended),
        (S::PastItsMemoryCap, E::End, S::Ended),
        (S::Ended, E::Forget, S::Gone),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_job_whose_command_could_not_run_leaves_nothing_and_never_reads_as_ended() {
        assert_eq!(State::Starting.on(Event::CannotRun), Some(State::Gone));
        assert_eq!(State::Starting.on(Event::End), None);
    }

    #[test]
    fn a_job_is_ended_for_one_reason_the_first_that_came() {
        assert_eq!(State::Stopping.on(Event::PassLimit), None);
        assert_eq!(State::PastItsLimit.on(Event::Stop), None);
        assert_eq!(State::PastItsLimit.on(Event::PassMemoryCap), None);
        assert_eq!(State::PastItsMemoryCap.on(Event::Stop), None);
    }

    #[test]
    fn only_a_job_that_ended_is_forgotten() {
        for state in [
            State::Starting,
            State::Running,
            State::Stopping,
            State::PastItsLimit,
            State::PastItsMemoryCap,
        ] {
            assert_eq!(state.on(Event::Forget), None, "{state}");
        }
        assert_eq!(State::Ended.on(Event::Forget), Some(State::Gone));
    }
}
