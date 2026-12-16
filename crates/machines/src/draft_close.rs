use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Clear,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Failed,
    Closed,
    NoLongerNeeded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "draft_close";
    const INITIAL: Self = S::Clear;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Clear, E::Failed, S::Pending),
        (S::Pending, E::Failed, S::Pending),
        (S::Pending, E::Closed, S::Clear),
        (S::Pending, E::NoLongerNeeded, S::Clear),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_failed_close_stays_pending_until_it_succeeds_or_is_no_longer_needed() {
        assert_eq!(State::INITIAL.on(Event::Failed), Some(State::Pending));
        assert_eq!(State::Pending.on(Event::Failed), Some(State::Pending));
        for event in [Event::Closed, Event::NoLongerNeeded] {
            assert_eq!(State::Pending.on(event), Some(State::Clear));
            assert_eq!(State::Clear.on(event), None);
        }
    }
}
