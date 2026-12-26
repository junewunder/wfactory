use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Refused,
    AllowedOnce,
    Quiet,
    WaitsForGit,
    Used,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AllowOnce,
    KeepQuiet,
    RunGit,
    PassOneHook,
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
        (S::AllowedOnce, E::RunGit, S::WaitsForGit),
        (S::WaitsForGit, E::PassOneHook, S::WaitsForGit),
        (S::WaitsForGit, E::Use, S::Used),
        (S::WaitsForGit, E::Expire, S::Used),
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
    fn a_call_waits_for_gits_hooks_only_after_it_was_allowed_and_then_is_used_up() {
        step(State::INITIAL, Event::RunGit).unwrap_err();
        let waits = step(State::AllowedOnce, Event::RunGit).unwrap();
        for allows_anew in [Event::AllowOnce, Event::KeepQuiet, Event::RunGit] {
            step(waits, allows_anew).unwrap_err();
        }
        assert_eq!(step(waits, Event::PassOneHook), Ok(waits));
        for ends in [Event::Use, Event::Expire] {
            assert_eq!(step(waits, ends), Ok(State::Used));
        }
        step(State::Used, Event::PassOneHook).unwrap_err();
    }

    #[test]
    fn nothing_brings_an_expired_refusal_back() {
        for allowed in [State::Refused, State::AllowedOnce, State::Quiet] {
            assert_eq!(step(allowed, Event::Expire), Ok(State::Expired));
        }
        assert!(State::Expired.is_final());
    }
}
