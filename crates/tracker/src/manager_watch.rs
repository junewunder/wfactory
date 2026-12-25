use jiff::Timestamp;
use machines::Machine;
use machines::manager_watch::{Event, State};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use store::Store;

use crate::latest_moves::{Told, latest_moves, told_and_not_over};
use crate::{Error, KEEPER_ACTOR};

const THE_ONE_MANAGER: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowManagerTold {
    pub since: Timestamp,
    pub says: String,
}

#[derive(Serialize, Deserialize)]
struct Detail {
    since: Timestamp,
}

pub struct ManagerWatch<'store> {
    store: &'store mut Store,
}

impl<'store> ManagerWatch<'store> {
    pub fn new(store: &'store mut Store) -> ManagerWatch<'store> {
        ManagerWatch { store }
    }

    pub fn is_told_since(&self) -> Result<Option<Timestamp>, Error> {
        for moved in latest_moves(self.store.sql()?, State::NAME)? {
            if moved.state::<State>()? == State::Slow {
                let detail: Detail = serde_json::from_str(&moved.detail)
                    .map_err(|_| moved.unread("detail", &moved.detail))?;
                return Ok(Some(detail.since));
            }
        }
        Ok(None)
    }

    pub fn see(&mut self, slow: Option<&SlowManagerTold>, now: Timestamp) -> Result<(), Error> {
        let told = self.is_told_since()?;
        if told == slow.map(|slow| slow.since) {
            return Ok(());
        }
        let mut change = self.store.change()?;
        if let Some(since) = told {
            change.transition(
                THE_ONE_MANAGER,
                State::Slow,
                Event::AnswerInTime,
                KEEPER_ACTOR,
                "",
                serde_json::to_value(Detail { since })?,
                now,
            )?;
        }
        if let Some(slow) = slow {
            change.transition(
                THE_ONE_MANAGER,
                State::INITIAL,
                Event::LeaveCallsUnanswered,
                KEEPER_ACTOR,
                &slow.says,
                serde_json::to_value(Detail { since: slow.since })?,
                now,
            )?;
        }
        change.commit()?;
        Ok(())
    }
}

pub(crate) fn manager_still_slow(
    conn: &Connection,
    after: i64,
    upto: i64,
) -> Result<Vec<Told>, Error> {
    told_and_not_over(
        conn,
        State::NAME,
        (
            Event::LeaveCallsUnanswered.into(),
            Event::AnswerInTime.into(),
        ),
        (after, upto),
    )
}
