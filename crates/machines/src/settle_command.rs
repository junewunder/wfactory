use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Runs,
    CannotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    CouldNotRun,
    Judged,
    LanderEnded,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "settle_command";
    const INITIAL: Self = S::Runs;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Runs, E::CouldNotRun, S::CannotRun),
        (S::CannotRun, E::CouldNotRun, S::CannotRun),
        (S::CannotRun, E::Judged, S::Runs),
        (S::CannotRun, E::LanderEnded, S::Runs),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::Machine;

    #[test]
    fn a_command_that_could_not_run_stays_so_until_it_judged_a_conflict_or_its_lander_ended() {
        for (from, event, to) in State::TABLE {
            assert_eq!(
                *to == State::CannotRun,
                *event == Event::CouldNotRun,
                "{from} on {event}"
            );
        }
    }
}
