use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::Machine;
use machines::keeper_watch::{Event, State};
use rusqlite::{Connection, params};
use serde_json::json;
use store::Store;

use crate::latest_moves::latest_moves;
use crate::{Error, KEEPER_ACTOR};

pub const KEEPER_PREFIX: &str = "wf-keeper-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeeperTold {
    pub number: u32,
    pub since: Timestamp,
    pub says: String,
}

pub struct KeeperWatch<'store> {
    store: &'store mut Store,
}

impl<'store> KeeperWatch<'store> {
    pub fn new(store: &'store mut Store) -> KeeperWatch<'store> {
        KeeperWatch { store }
    }

    pub fn see(&mut self, failing: &[KeeperTold], now: Timestamp) -> Result<(), Error> {
        let mut told = told_failing(self.store.sql()?)?;
        let news: Vec<&KeeperTold> = failing
            .iter()
            .filter(|keeper| told.remove(&i64::from(keeper.number)).is_none())
            .collect();
        if news.is_empty() && told.is_empty() {
            return Ok(());
        }
        let mut change = self.store.change()?;
        for (keeper, state) in told {
            change.transition(
                keeper,
                state,
                Event::Recover,
                KEEPER_ACTOR,
                "",
                json!({}),
                now,
            )?;
        }
        for keeper in news {
            change.transition(
                i64::from(keeper.number),
                State::INITIAL,
                Event::Fail,
                KEEPER_ACTOR,
                &keeper.says,
                json!({ "since": keeper.since }),
                now,
            )?;
        }
        change.commit()?;
        Ok(())
    }
}

fn told_failing(conn: &Connection) -> Result<BTreeMap<i64, State>, Error> {
    let mut failing = BTreeMap::new();
    for moved in latest_moves(conn, State::NAME)? {
        let state: State = moved.state()?;
        if state == State::Failing {
            failing.insert(moved.subject, state);
        }
    }
    Ok(failing)
}

pub(crate) struct FailureTold {
    pub(crate) keeper: String,
    pub(crate) at: i64,
    pub(crate) says: String,
}

pub(crate) fn keepers_still_failing(
    conn: &Connection,
    after: i64,
    upto: i64,
) -> Result<Vec<FailureTold>, Error> {
    Ok(conn
        .prepare(
            "SELECT failed.subject, failed.at, failed.note FROM transition AS failed
             WHERE failed.machine = ?1 AND failed.event = ?2 AND failed.id > ?3 AND failed.id <= ?4
               AND NOT EXISTS (SELECT 1 FROM transition AS recovered
                 WHERE recovered.machine = ?1 AND recovered.subject = failed.subject
                   AND recovered.event = ?5 AND recovered.id > failed.id)
             ORDER BY failed.id",
        )?
        .query_map(
            params![
                State::NAME,
                Event::Fail.to_string(),
                after,
                upto,
                Event::Recover.to_string()
            ],
            |row| {
                Ok(FailureTold {
                    keeper: format!("{KEEPER_PREFIX}{:08x}", row.get::<_, u32>(0)?),
                    at: row.get(1)?,
                    says: row.get(2)?,
                })
            },
        )?
        .collect::<Result<_, _>>()?)
}
