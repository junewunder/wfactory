use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    NotAccepted,
    VersionsAccepted,
    DefaultBranchAccepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    AcceptVersion,
    AcceptDefaultBranch,
    RemoteChanges,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "file_trust";
    const INITIAL: Self = S::NotAccepted;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::NotAccepted, E::AcceptVersion, S::VersionsAccepted),
        (
            S::NotAccepted,
            E::AcceptDefaultBranch,
            S::DefaultBranchAccepted,
        ),
        (S::VersionsAccepted, E::AcceptVersion, S::VersionsAccepted),
        (
            S::VersionsAccepted,
            E::AcceptDefaultBranch,
            S::DefaultBranchAccepted,
        ),
        (S::VersionsAccepted, E::RemoteChanges, S::NotAccepted),
        (
            S::DefaultBranchAccepted,
            E::AcceptVersion,
            S::DefaultBranchAccepted,
        ),
        (S::DefaultBranchAccepted, E::RemoteChanges, S::NotAccepted),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn the_default_branch_is_accepted_only_by_a_yes_to_it() {
        for state in State::iter().filter(|state| *state != State::DefaultBranchAccepted) {
            for event in Event::iter() {
                assert_eq!(
                    state.on(event) == Some(State::DefaultBranchAccepted),
                    event == Event::AcceptDefaultBranch,
                    "{state} {event}"
                );
            }
        }
    }

    #[test]
    fn another_remote_leaves_nothing_accepted() {
        for state in State::iter().filter(|state| *state != State::INITIAL) {
            assert_eq!(state.on(Event::RemoteChanges), Some(State::NotAccepted));
        }
    }
}
