use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Known,
    SwitchedElsewhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SwitchElsewhere,
    SwitchItself,
    SwitchBack,
    Tell,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "known_branch";
    const INITIAL: Self = S::Known;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Known, E::SwitchElsewhere, S::SwitchedElsewhere),
        (S::Known, E::SwitchItself, S::Known),
        (S::SwitchedElsewhere, E::SwitchItself, S::Known),
        (S::SwitchedElsewhere, E::SwitchBack, S::Known),
        (S::SwitchedElsewhere, E::Tell, S::Known),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_switch_made_elsewhere_is_told_once_and_one_of_the_session_never() {
        assert_eq!(State::Known.on(Event::Tell), None);
        assert_eq!(State::Known.on(Event::SwitchItself), Some(State::Known));
        let switched = State::Known.on(Event::SwitchElsewhere).unwrap();
        assert_eq!(switched, State::SwitchedElsewhere);
        for settles in [Event::Tell, Event::SwitchItself, Event::SwitchBack] {
            assert_eq!(switched.on(settles), Some(State::Known));
        }
    }
}
