use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Watching,
    Thinking,
    Consulting,
    Verifying,
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Wake,
    Consult,
    Advice,
    Dispatch,
    Confirm,
    Defer,
    Changed,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "overseer";
    const INITIAL: Self = S::Watching;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Watching, E::Wake, S::Thinking),
        (S::Thinking, E::Consult, S::Consulting),
        (S::Consulting, E::Advice, S::Thinking),
        (S::Consulting, E::Defer, S::Waiting),
        (S::Thinking, E::Dispatch, S::Verifying),
        (S::Thinking, E::Defer, S::Waiting),
        (S::Verifying, E::Confirm, S::Watching),
        (S::Verifying, E::Defer, S::Waiting),
        (S::Waiting, E::Changed, S::Watching),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_before_dispatching_again() {
        assert_eq!(S::Verifying.on(E::Dispatch), None);
        assert_eq!(S::Verifying.on(E::Confirm), Some(S::Watching));
        assert_eq!(S::Waiting.on(E::Wake), None);
    }
}
