use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::attendance::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::{Change, Store};

use crate::{Error, RunId};

pub const UNATTENDED_AFTER: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attended {
    pub by: String,
    pub attended_at: Timestamp,
    pub waiting_until: Option<Timestamp>,
}

impl Attended {
    fn state(&self) -> State {
        match self.waiting_until {
            None => State::Attended,
            Some(_) => State::WaitingForNews,
        }
    }

    pub fn unattended_since(&self, now: Timestamp) -> Option<Timestamp> {
        let last_heard = self.waiting_until.unwrap_or(self.attended_at);
        (now.duration_since(last_heard) >= UNATTENDED_AFTER).then_some(last_heard)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attends {
    pub run: RunId,
    pub now: Attended,
    pub before: Option<Attended>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverseerWait {
    Recorded,
    SupersededBy(String),
    NoRunToAttend,
}

fn key(run: RunId) -> String {
    format!("attended/{run}")
}

pub fn attended(conn: &Connection, run: RunId) -> Result<Option<Attended>, Error> {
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
                column: "meta attended",
                value: saved,
            })
        })
        .transpose()
}

pub(crate) struct LatestRun {
    pub(crate) id: RunId,
    open: bool,
}

pub(crate) fn latest_run(conn: &Connection) -> Result<Option<LatestRun>, Error> {
    Ok(conn
        .query_row(
            "SELECT id, ended_at IS NULL FROM run ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok(LatestRun {
                    id: RunId(row.get(0)?),
                    open: row.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn superseded_by(conn: &Connection, name: &str) -> Result<Option<String>, Error> {
    let Some(run) = latest_run(conn)? else {
        return Ok(None);
    };
    Ok(attended(conn, run.id)?
        .map(|attended| attended.by)
        .filter(|by| by != name))
}

fn record(
    change: &mut Change<'_>,
    run: RunId,
    found: Option<&Attended>,
    event: Event,
    to: &Attended,
    now: Timestamp,
) -> Result<(), Error> {
    change.transition(
        run.0,
        found.map_or(State::INITIAL, Attended::state),
        event,
        &to.by,
        "",
        serde_json::json!({
            "waiting_until": to.waiting_until,
            "before": found.map(|before| &before.by),
        }),
        now,
    )?;
    change.sql().execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key(run), serde_json::to_string(to)?],
    )?;
    Ok(())
}

pub struct Attendance<'store> {
    store: &'store mut Store,
}

impl<'store> Attendance<'store> {
    pub fn new(store: &'store mut Store) -> Attendance<'store> {
        Attendance { store }
    }

    pub fn attend(&mut self, name: &str, now: Timestamp) -> Result<Attends, Error> {
        let mut change = self.store.change()?;
        let run = latest_run(change.sql())?
            .filter(|run| run.open)
            .ok_or(Error::NoOpenRun)?
            .id;
        let before = attended(change.sql(), run)?;
        let attends = Attended {
            by: name.to_owned(),
            attended_at: now,
            waiting_until: None,
        };
        record(
            &mut change,
            run,
            before.as_ref(),
            Event::Attend,
            &attends,
            now,
        )?;
        change.commit()?;
        Ok(Attends {
            run,
            now: attends,
            before,
        })
    }

    pub fn wait(
        &mut self,
        name: &str,
        until: Timestamp,
        now: Timestamp,
    ) -> Result<OverseerWait, Error> {
        let mut change = self.store.change()?;
        let Some(run) = latest_run(change.sql())? else {
            return Ok(OverseerWait::NoRunToAttend);
        };
        match attended(change.sql(), run.id)? {
            Some(found) if found.by != name => Ok(OverseerWait::SupersededBy(found.by)),
            None if run.open => Err(Error::NobodyAttends {
                run: run.id,
                name: name.to_owned(),
            }),
            Some(found) if run.open => {
                let waits = Attended {
                    waiting_until: Some(until),
                    ..found.clone()
                };
                record(&mut change, run.id, Some(&found), Event::Wait, &waits, now)?;
                change.commit()?;
                Ok(OverseerWait::Recorded)
            }
            _ => Ok(OverseerWait::NoRunToAttend),
        }
    }
}
