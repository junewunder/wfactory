use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Reserved,
    HeldByItsJob,
    GivenBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Loaded,
    LaunchFailed,
    LauncherGone,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "reservation";
    const INITIAL: Self = S::Reserved;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Reserved, E::Loaded, S::HeldByItsJob),
        (S::Reserved, E::LaunchFailed, S::GivenBack),
        (S::Reserved, E::LauncherGone, S::GivenBack),
    ];
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_reservation_ends_once_whatever_becomes_of_its_launch() {
        for event in Event::iter() {
            let after = State::Reserved.on(event);
            assert!(after.is_some_and(Machine::is_final), "{event}: {after:?}");
        }
    }

    #[test]
    fn only_a_job_the_service_manager_has_loaded_takes_over_what_was_reserved_for_it() {
        for event in Event::iter() {
            assert_eq!(
                State::Reserved.on(event) == Some(State::HeldByItsJob),
                event == Event::Loaded,
                "{event}"
            );
        }
    }
}
