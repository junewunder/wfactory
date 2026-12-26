use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Unlabelled,
    ByAgent,
    ByPerson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AgentLabels,
    PersonLabels,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "follow_up_label";
    const INITIAL: Self = S::Unlabelled;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Unlabelled, E::AgentLabels, S::ByAgent),
        (S::Unlabelled, E::PersonLabels, S::ByPerson),
        (S::ByAgent, E::AgentLabels, S::ByAgent),
        (S::ByAgent, E::PersonLabels, S::ByPerson),
        (S::ByPerson, E::PersonLabels, S::ByPerson),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_person_can_change_any_label_and_an_agent_never_a_persons() {
        for state in State::iter() {
            assert_eq!(state.on(Event::PersonLabels), Some(State::ByPerson));
            let is_a_persons = state == State::ByPerson;
            assert_eq!(state.on(Event::AgentLabels).is_none(), is_a_persons);
        }
    }
}
