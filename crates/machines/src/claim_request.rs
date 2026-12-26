use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Asking,
    Asked,
    Answered,
    LetGo,
    Taken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Commented,
    HolderShowedLife,
    DraftGone,
    TookOver,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "claim_request";
    const INITIAL: Self = S::Asking;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Asking, E::Commented, S::Asked),
        (S::Asking, E::HolderShowedLife, S::Answered),
        (S::Asking, E::DraftGone, S::LetGo),
        (S::Asked, E::HolderShowedLife, S::Answered),
        (S::Asked, E::DraftGone, S::LetGo),
        (S::Asked, E::TookOver, S::Taken),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_claim_is_taken_over_only_after_its_holder_was_asked() {
        assert_eq!(State::INITIAL.on(Event::TookOver), None);
        let asked = State::INITIAL.on(Event::Commented).unwrap();
        assert_eq!(asked.on(Event::TookOver), Some(State::Taken));
    }

    #[test]
    fn a_sign_of_life_ends_a_request_for_good() {
        for state in [State::Asking, State::Asked] {
            let ended = state.on(Event::HolderShowedLife).unwrap();
            assert_eq!(ended, State::Answered);
            assert!(ended.is_final());
        }
    }
}
