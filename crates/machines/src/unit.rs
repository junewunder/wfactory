use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::Machine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum State {
    Queued,
    Claimed,
    Parking,
    Dropping,
    Requeueing,
    Waiting,
    ReadyToLand,
    Landing,
    Recalling,
    Done,
    Stuck,
    Parked,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, EnumString, EnumIter, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Event {
    Claim,
    Renew,
    Finish,
    Release,
    Expire,
    Escalate,
    Requeue,
    Park,
    Unpark,
    Drop,
    HandOff,
    Take,
    Land,
    Refuse,
    PutBack,
    Recall,
    Stop,
    Suspend,
    Resume,
    Note,
    Edit,
    Settle,
    Vouch,
}

use Event as E;
use State as S;

impl Machine for State {
    type Event = Event;
    const NAME: &'static str = "unit";
    const INITIAL: Self = S::Queued;
    const TABLE: &'static [(Self, Event, Self)] = &[
        (S::Queued, E::Claim, S::Claimed),
        (S::Queued, E::Park, S::Parked),
        (S::Queued, E::Drop, S::Dropped),
        (S::Queued, E::Note, S::Queued),
        (S::Queued, E::Edit, S::Queued),
        (S::Claimed, E::Renew, S::Claimed),
        (S::Claimed, E::Finish, S::Done),
        (S::Claimed, E::Release, S::Queued),
        (S::Claimed, E::Expire, S::Queued),
        (S::Claimed, E::Escalate, S::Stuck),
        (S::Claimed, E::HandOff, S::ReadyToLand),
        (S::Claimed, E::Suspend, S::Waiting),
        (S::Claimed, E::Park, S::Parking),
        (S::Claimed, E::Drop, S::Dropping),
        (S::Claimed, E::Requeue, S::Requeueing),
        (S::Parking, E::Renew, S::Parking),
        (S::Parking, E::Drop, S::Dropping),
        (S::Parking, E::Finish, S::Done),
        (S::Parking, E::Stop, S::Parked),
        (S::Dropping, E::Renew, S::Dropping),
        (S::Dropping, E::Finish, S::Done),
        (S::Dropping, E::Stop, S::Dropped),
        (S::Requeueing, E::Renew, S::Requeueing),
        (S::Requeueing, E::Park, S::Parking),
        (S::Requeueing, E::Drop, S::Dropping),
        (S::Requeueing, E::Finish, S::Done),
        (S::Requeueing, E::Stop, S::Queued),
        (S::Waiting, E::Resume, S::Claimed),
        (S::Waiting, E::Park, S::Parked),
        (S::Waiting, E::Drop, S::Dropped),
        (S::Waiting, E::Note, S::Waiting),
        (S::ReadyToLand, E::Take, S::Landing),
        (S::ReadyToLand, E::Park, S::Parked),
        (S::ReadyToLand, E::Drop, S::Dropped),
        (S::Landing, E::Land, S::Done),
        (S::Landing, E::Refuse, S::Queued),
        (S::Landing, E::Escalate, S::Stuck),
        (S::Landing, E::PutBack, S::ReadyToLand),
        (S::Landing, E::Recall, S::Recalling),
        (S::Recalling, E::Stop, S::Parked),
        (S::Recalling, E::Land, S::Done),
        (S::Stuck, E::Requeue, S::Queued),
        (S::Stuck, E::Park, S::Parked),
        (S::Stuck, E::Drop, S::Dropped),
        (S::Stuck, E::Note, S::Stuck),
        (S::Stuck, E::Edit, S::Stuck),
        (S::Stuck, E::Settle, S::Done),
        (S::Stuck, E::Vouch, S::Done),
        (S::Parked, E::Unpark, S::Queued),
        (S::Parked, E::Drop, S::Dropped),
        (S::Parked, E::Note, S::Parked),
        (S::Parked, E::Edit, S::Parked),
        (S::Parked, E::Settle, S::Done),
        (S::Parked, E::Vouch, S::Done),
    ];
}

pub fn leaves_the_unit_where_it_is(event: Event) -> bool {
    matches!(event, E::Note | E::Edit)
}

pub fn holds_a_candidate(state: State) -> bool {
    matches!(state, S::ReadyToLand | S::Landing | S::Recalling)
}

pub fn is_called_off(state: State) -> bool {
    matches!(state, S::Parking | S::Dropping | S::Requeueing)
}

pub fn is_held(state: State) -> bool {
    state == S::Claimed || is_called_off(state)
}

pub fn after_handback(attempt: u32, max_attempts: u32) -> Event {
    if attempt >= max_attempts {
        Event::Escalate
    } else {
        Event::Release
    }
}

pub fn after_refusal(refusals: u32, max_refusals: u32) -> Event {
    if refusals >= max_refusals {
        Event::Escalate
    } else {
        Event::Refuse
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use strum::IntoEnumIterator;

    use super::{Event, State, after_handback, after_refusal, is_called_off, is_held};
    use crate::step;

    #[test]
    fn a_note_keeps_the_state_of_a_unit_at_rest_and_is_refused_on_any_other() {
        for state in State::iter() {
            let at_rest = matches!(
                state,
                State::Queued | State::Waiting | State::Stuck | State::Parked
            );
            assert_eq!(
                step(state, Event::Note).ok(),
                at_rest.then_some(state),
                "{state}"
            );
        }
    }

    #[test]
    fn an_edit_keeps_the_state_of_a_unit_no_attempt_reads_and_is_refused_on_any_other() {
        for state in State::iter() {
            let unread = matches!(state, State::Queued | State::Stuck | State::Parked);
            assert_eq!(
                step(state, Event::Edit).ok(),
                unread.then_some(state),
                "{state}"
            );
        }
    }

    #[test]
    fn only_a_stuck_or_parked_unit_is_done_by_proof_that_it_landed_or_on_a_persons_word() {
        for state in State::iter() {
            let set_aside = matches!(state, State::Stuck | State::Parked);
            for event in [Event::Settle, Event::Vouch] {
                assert_eq!(
                    step(state, event).ok(),
                    set_aside.then_some(State::Done),
                    "{state} {event}"
                );
            }
        }
    }

    #[test]
    fn a_called_off_unit_ends_as_it_was_asked_to_or_done() {
        for (asked, called_off, end) in [
            (Event::Park, State::Parking, State::Parked),
            (Event::Drop, State::Dropping, State::Dropped),
            (Event::Requeue, State::Requeueing, State::Queued),
        ] {
            assert_eq!(step(State::Claimed, asked).unwrap(), called_off);
            assert!(is_called_off(called_off) && is_held(called_off));
            assert_eq!(step(called_off, Event::Stop).unwrap(), end);
            assert_eq!(step(called_off, Event::Finish).unwrap(), State::Done);
            for event in Event::iter() {
                let queued = step(called_off, event).ok() == Some(State::Queued);
                assert_eq!(
                    queued,
                    (called_off, event) == (State::Requeueing, Event::Stop),
                    "{called_off} {event}"
                );
            }
        }
    }

    #[test]
    fn only_a_stuck_unit_or_one_a_lane_works_on_is_requeued() {
        for state in State::iter() {
            let to = match state {
                State::Stuck => Some(State::Queued),
                State::Claimed => Some(State::Requeueing),
                _ => None,
            };
            assert_eq!(step(state, Event::Requeue).ok(), to, "{state}");
        }
    }

    #[test]
    fn states_and_events_parse_back_from_snake_case() {
        for state in State::iter() {
            assert_eq!(State::from_str(&state.to_string()).unwrap(), state);
        }
        for event in Event::iter() {
            assert_eq!(Event::from_str(&event.to_string()).unwrap(), event);
        }
        assert!(State::from_str("Queued").is_err());
    }

    #[test]
    fn a_handback_escalates_once_the_attempts_are_used_up() {
        assert_eq!(after_handback(1, 3), Event::Release);
        assert_eq!(after_handback(2, 3), Event::Release);
        assert_eq!(after_handback(3, 3), Event::Escalate);
        assert_eq!(after_handback(4, 3), Event::Escalate);
    }

    #[test]
    fn a_refused_landing_escalates_once_its_refusals_are_used_up_apart_from_attempts() {
        assert_eq!(after_refusal(1, 3), Event::Refuse);
        assert_eq!(after_refusal(3, 3), Event::Escalate);
    }
}
