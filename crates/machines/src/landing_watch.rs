use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Landing,
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Stall,
    Resume,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "landing_watch";
    const INITIAL: Self = S::Landing;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Landing, E::Stall, S::Stalled),
        (S::Stalled, E::Resume, S::Landing),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn one_stall_is_recorded_once_until_landing_resumes() {
        assert_eq!(State::Stalled.on(Event::Stall), None);
        assert_eq!(State::Stalled.on(Event::Resume), Some(State::Landing));
    }
}
