use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr,
)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    #[default]
    Busy,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    TookNothing,
    TookAUnit,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "lane_idle";
    const INITIAL: Self = S::Busy;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Busy, E::TookNothing, S::Idle),
        (S::Idle, E::TookNothing, S::Idle),
        (S::Idle, E::TookAUnit, S::Busy),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_lane_stays_idle_through_every_look_until_it_takes_a_unit() {
        assert_eq!(State::Busy.on(Event::TookNothing), Some(State::Idle));
        assert_eq!(State::Idle.on(Event::TookNothing), Some(State::Idle));
        assert_eq!(State::Idle.on(Event::TookAUnit), Some(State::Busy));
    }

    #[test]
    fn a_lane_that_was_not_idle_has_no_idle_time_to_end() {
        assert_eq!(State::Busy.on(Event::TookAUnit), None);
    }
}
