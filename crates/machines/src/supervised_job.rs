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
    Lost,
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
    TakeOver,
    Lose,
    Forget,
    Restart,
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
        (S::Running, E::TakeOver, S::Running),
        (S::Stopping, E::TakeOver, S::Stopping),
        (S::PastItsLimit, E::TakeOver, S::PastItsLimit),
        (S::PastItsMemoryCap, E::TakeOver, S::PastItsMemoryCap),
        (S::Stopping, E::Lose, S::Lost),
        (S::PastItsLimit, E::Lose, S::Lost),
        (S::PastItsMemoryCap, E::Lose, S::Lost),
        (S::Ended, E::Forget, S::Gone),
        (S::Lost, E::Forget, S::Gone),
        (S::Starting, E::Restart, S::Gone),
        (S::Running, E::Restart, S::Gone),
        (S::Stopping, E::Restart, S::Gone),
        (S::PastItsLimit, E::Restart, S::Gone),
        (S::PastItsMemoryCap, E::Restart, S::Gone),
        (S::Ended, E::Restart, S::Gone),
        (S::Lost, E::Restart, S::Gone),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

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
    fn a_restart_of_the_machine_leaves_no_job_in_any_state() {
        for state in State::iter().filter(|state| !state.is_final()) {
            assert_eq!(state.on(Event::Restart), Some(State::Gone), "{state}");
        }
    }

    #[test]
    fn a_job_is_lost_only_once_it_was_told_to_end_and_never_after_its_end_was_seen() {
        for state in [State::Starting, State::Running, State::Ended] {
            assert_eq!(state.on(Event::Lose), None, "{state}");
        }
        assert_eq!(State::Lost.on(Event::End), None);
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
        for state in [State::Ended, State::Lost] {
            assert_eq!(state.on(Event::Forget), Some(State::Gone), "{state}");
        }
    }
}
