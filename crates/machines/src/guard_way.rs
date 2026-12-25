use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    AsTheCodeSays,
    StrictHere,
    WatchingHere,
    EndedByTheCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    MakeStrict,
    MakeWatch,
    CodeChanges,
    Tell,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "guard_way";
    const INITIAL: Self = S::AsTheCodeSays;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::AsTheCodeSays, E::MakeStrict, S::StrictHere),
        (S::AsTheCodeSays, E::MakeWatch, S::WatchingHere),
        (S::StrictHere, E::MakeStrict, S::StrictHere),
        (S::StrictHere, E::MakeWatch, S::WatchingHere),
        (S::StrictHere, E::CodeChanges, S::EndedByTheCode),
        (S::WatchingHere, E::MakeWatch, S::WatchingHere),
        (S::WatchingHere, E::MakeStrict, S::StrictHere),
        (S::WatchingHere, E::CodeChanges, S::EndedByTheCode),
        (S::EndedByTheCode, E::Tell, S::AsTheCodeSays),
        (S::EndedByTheCode, E::MakeStrict, S::StrictHere),
        (S::EndedByTheCode, E::MakeWatch, S::WatchingHere),
    ];
}

#[cfg(test)]
mod tests {
    use super::{Event, State};
    use crate::{Machine, step};

    #[test]
    fn a_setting_of_the_machine_that_the_code_ended_is_told_before_the_code_holds_again() {
        for set in [Event::MakeStrict, Event::MakeWatch] {
            let here = step(State::INITIAL, set).unwrap();
            step(here, Event::Tell).unwrap_err();
            let ended = step(here, Event::CodeChanges).unwrap();
            assert_eq!(ended, State::EndedByTheCode);
            assert_eq!(step(ended, Event::Tell), Ok(State::INITIAL));
        }
    }
}
