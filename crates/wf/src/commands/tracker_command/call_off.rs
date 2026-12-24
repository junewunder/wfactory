use anyhow::bail;
use jiff::SignedDuration;
use lane::Clock;
use machines::unit::{State, is_called_off};
use tracker::{Tracker, Unit};

use crate::SystemClock;

const LOOK_AGAIN: SignedDuration = SignedDuration::from_millis(200);

pub(super) fn wait_for_its_end(
    tracker: &Tracker<'_>,
    unit: Unit,
    wait: Option<SignedDuration>,
) -> anyhow::Result<Unit> {
    let Some(wait) = wait else {
        return Ok(unit);
    };
    let began = SystemClock.awake();
    let mut now = unit;
    while is_called_off(now.state) {
        if SystemClock.awake().saturating_sub(began) >= wait {
            bail!(
                "unit {} is still {} after {wait:#}: the call stands, and its lane ends it once it has stopped the attempt. tracker show {} says how it ended",
                now.id,
                now.state,
                now.id
            );
        }
        SystemClock.sleep(LOOK_AGAIN);
        now = tracker.show(now.id)?.0;
    }
    Ok(now)
}

pub(super) fn said_of(unit: &Unit) -> Option<String> {
    match unit.state {
        State::Parking | State::Dropping => Some(format!(
            "its attempt was called off: its lane stops it, keeps its files on its branch and then the unit is {}, unless it finishes first. tracker show {} says how it ended",
            if unit.state == State::Parking {
                State::Parked
            } else {
                State::Dropped
            },
            unit.id
        )),
        State::Done => Some(String::from(
            "it finished before it could be called off, so it is done",
        )),
        _ => None,
    }
}
