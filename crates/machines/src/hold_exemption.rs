use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotExempt,
    Exempt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Exempt,
    TakeBack,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "hold_exemption";
    const INITIAL: Self = S::NotExempt;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotExempt, E::Exempt, S::Exempt),
        (S::Exempt, E::TakeBack, S::NotExempt),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn an_exemption_keeps_its_first_reason_until_it_is_taken_back() {
        assert_eq!(State::Exempt.on(Event::Exempt), None);
        assert_eq!(State::Exempt.on(Event::TakeBack), Some(State::NotExempt));
        assert_eq!(State::NotExempt.on(Event::TakeBack), None);
    }
}
