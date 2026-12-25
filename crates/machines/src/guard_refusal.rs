use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Refused,
    AllowedOnce,
    Quiet,
    Used,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AllowOnce,
    KeepQuiet,
    Use,
    Expire,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "guard_refusal";
    const INITIAL: Self = S::Refused;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Refused, E::AllowOnce, S::AllowedOnce),
        (S::Refused, E::KeepQuiet, S::Quiet),
        (S::Refused, E::Expire, S::Expired),
        (S::AllowedOnce, E::Use, S::Used),
        (S::AllowedOnce, E::KeepQuiet, S::Quiet),
        (S::AllowedOnce, E::Expire, S::Expired),
        (S::Quiet, E::KeepQuiet, S::Quiet),
        (S::Quiet, E::Expire, S::Expired),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    #[test]
    fn a_call_goes_through_only_once_it_is_allowed_and_only_one_time() {
        step(State::INITIAL, Event::Use).unwrap_err();
        let allowed = step(State::INITIAL, Event::AllowOnce).unwrap();
        assert_eq!(step(allowed, Event::Use), Ok(State::Used));
        assert!(State::Used.is_final());
    }

    #[test]
    fn nothing_brings_an_expired_refusal_back() {
        for allowed in [State::Refused, State::AllowedOnce, State::Quiet] {
            assert_eq!(step(allowed, Event::Expire), Ok(State::Expired));
        }
        assert!(State::Expired.is_final());
    }
}
