use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    Running,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Start,
    Close,
    Reopen,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "experiment";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::Start, S::Running),
        (S::Open, E::Close, S::Closed),
        (S::Running, E::Close, S::Closed),
        (S::Closed, E::Reopen, S::Open),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_closed_experiment_only_reopens_and_must_be_started_again() {
        assert_eq!(State::Closed.on(Event::Start), None);
        assert_eq!(State::Closed.on(Event::Close), None);
        assert_eq!(State::Closed.on(Event::Reopen), Some(State::Open));
    }

    #[test]
    fn an_experiment_closes_whether_or_not_it_ran() {
        for state in [State::Open, State::Running] {
            assert_eq!(state.on(Event::Close), Some(State::Closed));
            assert_eq!(state.on(Event::Reopen), None);
        }
    }
}
