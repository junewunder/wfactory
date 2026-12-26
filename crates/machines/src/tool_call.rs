use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Open,
    AnswersNow,
    Cancelled,
    Answered,
    LeftUnanswered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Hurry,
    Cancel,
    End,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "tool_call";
    const INITIAL: Self = S::Open;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Open, E::Hurry, S::AnswersNow),
        (S::Open, E::Cancel, S::Cancelled),
        (S::AnswersNow, E::Cancel, S::Cancelled),
        (S::Open, E::End, S::Answered),
        (S::AnswersNow, E::End, S::Answered),
        (S::Cancelled, E::End, S::LeftUnanswered),
    ];
}

pub fn waits_no_longer(state: State) -> bool {
    state != S::Open
}

#[cfg(test)]
mod tests {
    use super::{Event, State, waits_no_longer};
    use crate::Machine;

    fn after(events: &[Event]) -> Option<State> {
        events
            .iter()
            .try_fold(State::INITIAL, |state, event| state.on(*event))
    }

    #[test]
    fn a_call_is_left_unanswered_exactly_when_it_was_cancelled_before_its_end() {
        use Event::{Cancel, End, Hurry};
        for (events, ends_as) in [
            (&[End][..], Some(State::Answered)),
            (&[Hurry, End], Some(State::Answered)),
            (&[Cancel, End], Some(State::LeftUnanswered)),
            (&[Hurry, Cancel, End], Some(State::LeftUnanswered)),
            (&[End, Cancel], None),
            (&[Cancel, Hurry], None),
        ] {
            assert_eq!(after(events), ends_as, "{events:?}");
        }
    }

    #[test]
    fn a_call_waits_only_until_it_is_told_anything() {
        assert!(!waits_no_longer(State::INITIAL));
        assert!(waits_no_longer(State::AnswersNow) && waits_no_longer(State::Cancelled));
    }
}
