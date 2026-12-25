use jiff::Timestamp;
use machines::unit::State;
use serde::{Serialize, Serializer};
use store::Store;

use crate::opened_sessions::{OpenedSessions, opened_sessions};
use crate::{
    Error, LaneWaits, Runs, Schedule, Settles, TakenRun, Tracker, UnitId, open_lane_waits,
    settle_carried,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandedBack {
    pub unit: UnitId,
    pub title: String,
    #[serde(serialize_with = "in_words")]
    pub was: State,
    #[serde(serialize_with = "in_words")]
    pub now: State,
}

fn in_words<S: Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(state)
}

pub fn settle_restored(
    store: &mut Store,
    note: &str,
    now: Timestamp,
) -> Result<Vec<HandedBack>, Error> {
    let handed_back = hand_back_units(store, note, now)?;
    if let Some(run) = Runs::new(store).open_run()? {
        Runs::new(store).close(&run, || now)?;
    }
    for wait in open_lane_waits(store.sql()?)? {
        LaneWaits::new(store).end_all(&wait.holder, || now)?;
    }
    for session in opened_sessions(store.sql()?)? {
        OpenedSessions::new(store).end(&session.app, &session.session, now)?;
    }
    let mut schedule = Schedule::new(store);
    for row in schedule.list()? {
        if row.running() {
            let taken = TakenRun {
                name: row.name,
                run: row.run,
            };
            schedule.end(&taken, Some(note), now)?;
        }
    }
    Ok(handed_back)
}

fn hand_back_units(
    store: &mut Store,
    note: &str,
    now: Timestamp,
) -> Result<Vec<HandedBack>, Error> {
    let mut handed_back = Vec::new();
    for unit in Tracker::new(store).list(None)? {
        let settled = match (unit.state, unit.candidate) {
            (
                State::Claimed
                | State::Waiting
                | State::Parking
                | State::Dropping
                | State::Requeueing,
                _,
            ) => {
                let mut change = store.change()?;
                let settled = settle_carried(&mut change, unit.id, &Settles::Resumes, note, now)?;
                change.commit()?;
                settled
            }
            (State::Landing | State::Recalling, Some(candidate)) => {
                Tracker::new(store).put_back_not_counted(unit.id, candidate, note, now)?
            }
            _ => continue,
        };
        handed_back.push(HandedBack {
            unit: unit.id,
            title: unit.title,
            was: unit.state,
            now: settled.state,
        });
    }
    Ok(handed_back)
}
