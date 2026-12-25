use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Lasting,
    ForAWhile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    SetForAWhile,
    ReplaceBoth,
    TimeIsUp,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "limit_for_a_while";
    const INITIAL: Self = S::Lasting;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Lasting, E::SetForAWhile, S::ForAWhile),
        (S::ForAWhile, E::SetForAWhile, S::ForAWhile),
        (S::ForAWhile, E::ReplaceBoth, S::Lasting),
        (S::ForAWhile, E::TimeIsUp, S::Lasting),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_limit_set_for_a_while_again_still_ends_at_the_lasting_one() {
        assert_eq!(
            State::ForAWhile.on(Event::SetForAWhile),
            Some(State::ForAWhile)
        );
        for event in [Event::ReplaceBoth, Event::TimeIsUp] {
            assert_eq!(State::ForAWhile.on(event), Some(State::Lasting));
            assert_eq!(State::Lasting.on(event), None);
        }
    }
}
