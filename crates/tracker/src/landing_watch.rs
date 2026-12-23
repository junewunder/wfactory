use jiff::Timestamp;
use machines::Machine;
use machines::landing_watch::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::{Error, KEEPER_ACTOR, RunId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalledLanding {
    pub since: Timestamp,
    pub says: String,
}

fn key(run: RunId) -> String {
    format!("landing_stalled/{run}")
}

pub fn stalled_landing(conn: &Connection, run: RunId) -> Result<Option<StalledLanding>, Error> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key(run)],
            |row| row.get(0),
        )
        .optional()?;
    saved
        .map(|saved| {
            serde_json::from_str(&saved).map_err(|_| Error::CorruptRun {
                id: run,
                column: "meta landing_stalled",
                value: saved,
            })
        })
        .transpose()
}

pub(crate) struct StallTold {
    pub(crate) run: RunId,
    pub(crate) at: i64,
    pub(crate) says: String,
}

pub(crate) fn stalls_not_over(
    conn: &Connection,
    after: i64,
    upto: i64,
) -> Result<Vec<StallTold>, Error> {
    Ok(conn
        .prepare(
            "SELECT stalled.subject, stalled.at, stalled.note FROM transition AS stalled
             WHERE stalled.machine = ?1 AND stalled.event = ?2 AND stalled.id > ?3 AND stalled.id <= ?4
               AND NOT EXISTS (SELECT 1 FROM transition AS resumed
                 WHERE resumed.machine = ?1 AND resumed.subject = stalled.subject
                   AND resumed.event = ?5 AND resumed.id > stalled.id)
             ORDER BY stalled.id",
        )?
        .query_map(
            params![
                State::NAME,
                Event::Stall.to_string(),
                after,
                upto,
                Event::Resume.to_string()
            ],
            |row| {
                Ok(StallTold {
                    run: RunId(row.get(0)?),
                    at: row.get(1)?,
                    says: row.get(2)?,
                })
            },
        )?
        .collect::<Result<_, _>>()?)
}

pub struct LandingWatch<'store> {
    store: &'store mut Store,
}

impl<'store> LandingWatch<'store> {
    pub fn new(store: &'store mut Store) -> LandingWatch<'store> {
        LandingWatch { store }
    }

    pub fn stall(
        &mut self,
        run: RunId,
        stalled: &StalledLanding,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        if stalled_landing(change.sql(), run)?.is_some() {
            return Ok(false);
        }
        change.transition(
            run.0,
            State::Landing,
            Event::Stall,
            KEEPER_ACTOR,
            &stalled.says,
            serde_json::json!({ "since": stalled.since }),
            now,
        )?;
        change.sql().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![key(run), serde_json::to_string(stalled)?],
        )?;
        change.commit()?;
        Ok(true)
    }

    pub fn resume(&mut self, run: RunId, why: &str, now: Timestamp) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let Some(stalled) = stalled_landing(change.sql(), run)? else {
            return Ok(false);
        };
        change.transition(
            run.0,
            State::Stalled,
            Event::Resume,
            KEEPER_ACTOR,
            why,
            serde_json::json!({ "since": stalled.since }),
            now,
        )?;
        change
            .sql()
            .execute("DELETE FROM meta WHERE key = ?1", params![key(run)])?;
        change.commit()?;
        Ok(true)
    }
}
