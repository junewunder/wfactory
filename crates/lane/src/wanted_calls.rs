use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::wanted_call::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::{Change, Store, Unlogged};
use tracker::UnitId;

use crate::Error;
use crate::ask_owner::open_step;
use crate::files_here::files_as_they_stand;
use crate::session::{SessionRef, SessionStart, fresh_session_id};
use crate::submit::Submitter;
use crate::tools::{SESSION_ACTOR, SessionScope};

#[derive(Debug, Clone, Copy)]
struct Asker<'a> {
    unit: UnitId,
    attempt: u32,
    effect: i64,
    session: &'a str,
}

impl<'a> From<&'a SessionScope> for Asker<'a> {
    fn from(scope: &'a SessionScope) -> Self {
        Self {
            unit: scope.unit.id,
            attempt: scope.attempt,
            effect: scope.effect,
            session: &scope.session,
        }
    }
}

#[derive(Debug, Serialize)]
struct Detail<'a> {
    unit: i64,
    attempt: u32,
    effect: i64,
    session: &'a str,
    tool: &'a str,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Wants {
    asks_once_for: Vec<String>,
    continues: Option<SessionRef>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct HeldDone {
    files: String,
    report: String,
}

impl HeldDone {
    pub fn if_wanted(
        store: &Store,
        (unit, attempt, effect): (UnitId, u32, i64),
        report: &str,
    ) -> Option<Self> {
        let scope = crate::session_scope(store, store.state_dir(), unit, attempt, effect).ok()?;
        let asker = Asker::from(&scope);
        let sql = store.sql().ok()?;
        for tool in &scope.ask.asks_once_for {
            if WantedCall::of(sql, asker, tool).ok()?.state == State::Uncalled {
                return Some(Self {
                    files: files_as_they_stand(&scope.workspace, "done").ok()?,
                    report: report.to_owned(),
                });
            }
        }
        None
    }

    pub fn on_same_files(
        sql: &Connection,
        effect: i64,
        dir: &Path,
    ) -> Result<Option<String>, Error> {
        let kept: Option<String> = sql
            .query_row(
                "SELECT json_extract(detail, '$.' || ?4) FROM transition
                 WHERE machine = ?1 AND event = ?2 AND json_extract(detail, '$.effect') = ?3
                 ORDER BY id LIMIT 1",
                params![
                    State::NAME,
                    Event::Ask.to_string(),
                    effect,
                    Unlogged::EndValue.field()
                ],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let Some(kept) = kept else {
            return Ok(None);
        };
        let done: Self = serde_json::from_str(&kept)?;
        Ok(files_as_they_stand(dir, "ended")
            .is_ok_and(|files| files == done.files)
            .then_some(done.report))
    }
}

struct WantedCall {
    id: i64,
    state: State,
}

impl WantedCall {
    fn of(sql: &Connection, asker: Asker<'_>, tool: &str) -> Result<WantedCall, Error> {
        let found: Option<(i64, String)> = sql
            .query_row(
                "SELECT subject, to_state FROM transition WHERE machine = ?1
                 AND json_extract(detail, '$.unit') = ?2 AND json_extract(detail, '$.attempt') = ?3
                 AND json_extract(detail, '$.session') = ?4 AND json_extract(detail, '$.tool') = ?5
                 ORDER BY id DESC LIMIT 1",
                params![
                    State::NAME,
                    asker.unit.0,
                    asker.attempt,
                    asker.session,
                    tool
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match found {
            Some((id, state)) => Ok(WantedCall {
                id,
                state: state.parse().map_err(|_| Error::Corrupt {
                    effect: asker.effect,
                    column: "transition.to_state",
                    value: state,
                })?,
            }),
            None => Ok(WantedCall {
                id: sql.query_row(
                    "SELECT coalesce(max(subject), 0) + 1 FROM transition WHERE machine = ?1",
                    [State::NAME],
                    |row| row.get(0),
                )?,
                state: State::INITIAL,
            }),
        }
    }

    fn moves(
        self,
        change: &mut Change<'_>,
        event: Event,
        asker: Asker<'_>,
        tool: &str,
        held: Option<HeldDone>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut detail = serde_json::to_value(Detail {
            unit: asker.unit.0,
            attempt: asker.attempt,
            effect: asker.effect,
            session: asker.session,
            tool,
        })?;
        if let Some(done) = held {
            detail[Unlogged::EndValue.field()] = serde_json::to_value(done)?;
        }
        change.transition(self.id, self.state, event, SESSION_ACTOR, "", detail, now)?;
        change.keep_out_of_the_log(Unlogged::EndValue);
        Ok(())
    }
}

pub(crate) fn asked_before_done(
    change: &mut Change<'_>,
    (unit, attempt, effect): (UnitId, u32, i64),
    sessions_from: uuid::Uuid,
    mut held: Option<HeldDone>,
    now: Timestamp,
) -> Result<Vec<String>, Error> {
    let (input, start): (String, Option<String>) = change.sql().query_row(
        "SELECT input, session_start FROM effect WHERE id = ?1",
        [effect],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Wants {
        asks_once_for,
        continues,
    } = serde_json::from_str(&input)?;
    if asks_once_for.is_empty() {
        return Ok(Vec::new());
    }
    let start = match start {
        Some(start) => serde_json::from_str(&start)?,
        None => SessionStart::Fresh {
            id: fresh_session_id(sessions_from, effect),
        },
    };
    let asker = Asker {
        unit,
        attempt,
        effect,
        session: start.session_id(continues.as_ref()),
    };
    let mut uncalled = Vec::new();
    let mut was_asked = false;
    for tool in asks_once_for {
        let call = WantedCall::of(change.sql(), asker, &tool)?;
        match call.state {
            State::Uncalled => uncalled.push(tool),
            State::AskedFor => {
                was_asked = true;
                call.moves(change, Event::SubmitAgain, asker, &tool, None, now)?;
            }
            State::CalledOnceAsked | State::LeftOut => was_asked = true,
            State::Called => {}
        }
    }
    if was_asked {
        return Ok(Vec::new());
    }
    for tool in &uncalled {
        WantedCall::of(change.sql(), asker, tool)?.moves(
            change,
            Event::Ask,
            asker,
            tool,
            held.take(),
            now,
        )?;
    }
    Ok(uncalled)
}

impl SessionScope {
    pub fn called(&self, store: &mut Store, tool: &str, now: Timestamp) -> Result<(), Error> {
        let is_wanted = self.ask.asks_once_for.iter().any(|wanted| wanted == tool);
        if self.submitter != Submitter::Session || !is_wanted {
            return Ok(());
        }
        let asker = Asker::from(self);
        let mut change = store.change()?;
        open_step(&change, self.unit.id, self.attempt, self.effect)?;
        let call = WantedCall::of(change.sql(), asker, tool)?;
        if call.state.on(Event::Call).is_none() {
            return Ok(());
        }
        call.moves(&mut change, Event::Call, asker, tool, None, now)?;
        change.commit()?;
        Ok(())
    }
}
