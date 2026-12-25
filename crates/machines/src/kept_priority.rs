use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotKept,
    Kept,
    OnUnit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Keep,
    GiveToUnit,
    SetOnUnit,
    IssueClosed,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "kept_priority";
    const INITIAL: Self = S::NotKept;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotKept, E::Keep, S::Kept),
        (S::Kept, E::Keep, S::Kept),
        (S::Kept, E::GiveToUnit, S::OnUnit),
        (S::Kept, E::IssueClosed, S::NotKept),
        (S::NotKept, E::SetOnUnit, S::OnUnit),
        (S::OnUnit, E::SetOnUnit, S::OnUnit),
        (S::OnUnit, E::Keep, S::Kept),
        (S::OnUnit, E::IssueClosed, S::NotKept),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_kept_priority_can_be_changed_and_is_given_to_one_unit_only() {
        assert_eq!(State::Kept.on(Event::Keep), Some(State::Kept));
        assert_eq!(State::Kept.on(Event::GiveToUnit), Some(State::OnUnit));
        assert_eq!(State::OnUnit.on(Event::GiveToUnit), None);
        assert_eq!(State::NotKept.on(Event::GiveToUnit), None);
    }

    #[test]
    fn a_closed_issue_ends_its_priority_whether_it_is_kept_or_on_its_unit() {
        for state in [State::Kept, State::OnUnit] {
            assert_eq!(state.on(Event::IssueClosed), Some(State::NotKept));
        }
        assert_eq!(State::NotKept.on(Event::IssueClosed), None);
    }
}
