use std::collections::BTreeMap;

use jiff::Timestamp;
use jobs::JobId;
use machines::Machine;
use machines::told_message::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use store::{Change, Store};

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::{Acting, Error, OWNER_ACTOR, OwnerAction, TRACKER_ACTOR, UnitId, fence_attempt, load};

pub const LONGEST_MESSAGE_BYTES: usize = 8 * 1024;

pub fn check_message(text: &str) -> Result<(), Error> {
    if text.trim().is_empty() {
        return Err(Error::EmptyMessage);
    }
    if text.len() > LONGEST_MESSAGE_BYTES {
        return Err(Error::MessageTooLong { bytes: text.len() });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToSession {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GivenIn {
    AnswerOf(String),
    PromptOfJob(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GivenTo {
    pub at: Timestamp,
    pub attempt: u32,
    pub effect: i64,
    #[serde(rename = "in")]
    pub given_in: GivenIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToldMessage {
    pub id: i64,
    pub unit: UnitId,
    pub text: String,
    pub told_by: String,
    pub told_at: Timestamp,
    pub why: String,
    #[serde(serialize_with = "crate::types::as_text")]
    pub state: State,
    pub given: Option<GivenTo>,
}

impl ToldMessage {
    pub fn for_the_session(&self) -> String {
        let from = if self.told_by == OWNER_ACTOR {
            String::from("the person who runs this factory")
        } else {
            format!(
                "{}, who acts for the person who runs this factory",
                self.told_by
            )
        };
        format!(
            "Message from {from}, written at {} about the unit you work on. wf gives it once. Follow it where it differs from what you were asked before.\n\n{}",
            self.told_at, self.text
        )
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Told {
    unit: i64,
    text: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Put {
    attempt: u32,
    effect: i64,
    #[serde(rename = "in")]
    given_in: GivenIn,
}

fn read(conn: &Connection) -> Result<Vec<ToldMessage>, Error> {
    type Row = (i64, i64, String, String, String, String);
    let rows: Vec<Row> = conn
        .prepare_cached(
            "SELECT subject, at, to_state, actor, note, detail FROM transition
             WHERE machine = ?1 ORDER BY id",
        )?
        .query_map(params![State::NAME], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut messages: BTreeMap<i64, ToldMessage> = BTreeMap::new();
    for (id, at, to, actor, why, detail) in rows {
        let corrupt = |value: String| Error::CorruptToldMessage { id, value };
        let moved_at = Timestamp::from_millisecond(at).map_err(|_| corrupt(at.to_string()))?;
        let state: State = to.parse().map_err(|_| corrupt(to))?;
        let Some(message) = messages.get_mut(&id) else {
            let told: Told = serde_json::from_str(&detail).map_err(|_| corrupt(detail))?;
            messages.insert(
                id,
                ToldMessage {
                    id,
                    unit: UnitId(told.unit),
                    text: told.text,
                    told_by: actor,
                    told_at: moved_at,
                    why,
                    state,
                    given: None,
                },
            );
            continue;
        };
        let came_from = std::mem::replace(&mut message.state, state);
        message.given = match state {
            State::Untold | State::Waiting => None,
            State::Given if came_from == State::InPrompt => message.given.take(),
            State::InPrompt | State::Given => {
                let put: Put = serde_json::from_str(&detail).map_err(|_| corrupt(detail))?;
                Some(GivenTo {
                    at: moved_at,
                    attempt: put.attempt,
                    effect: put.effect,
                    given_in: put.given_in,
                })
            }
        };
    }
    Ok(messages.into_values().collect())
}

pub fn told_messages(conn: &Connection, unit: UnitId) -> Result<Vec<ToldMessage>, Error> {
    let mut messages = read(conn)?;
    messages.retain(|message| message.unit == unit);
    Ok(messages)
}

fn not_given_yet(conn: &Connection, unit: UnitId) -> Result<Vec<ToldMessage>, Error> {
    let mut messages = told_messages(conn, unit)?;
    messages.retain(|message| !message.state.is_final());
    Ok(messages)
}

fn has_a_session(conn: &Connection, unit: UnitId, attempt: u32) -> Result<bool, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2
           AND kind IN ('session', 'review') AND result IS NULL)",
        )?
        .query_row(params![unit.0, attempt], |row| row.get(0))?)
}

fn still_reads_answers(conn: &Connection, to: ToSession) -> Result<bool, Error> {
    match fence_attempt(conn, to.unit, to.attempt) {
        Ok(_) => {}
        Err(Error::Stale { .. } | Error::CalledOff { .. } | Error::NoSuchUnit(_)) => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    }
    Ok(conn
        .prepare_cached(
            "SELECT NOT EXISTS(SELECT 1 FROM submission WHERE submission.effect = effect.id)
             FROM effect WHERE id = ?1 AND unit = ?2 AND attempt = ?3 AND result IS NULL",
        )?
        .query_row(params![to.effect, to.unit.0, to.attempt], |row| row.get(0))
        .optional()?
        .unwrap_or(false))
}

fn put_back_what_never_started(
    change: &mut Change<'_>,
    messages: &mut Vec<ToldMessage>,
    effect: i64,
    now: Timestamp,
) -> Result<(), Error> {
    for message in &mut *messages {
        let Some(given) = &message.given else {
            continue;
        };
        let GivenIn::PromptOfJob(tag) = &given.given_in else {
            continue;
        };
        if message.state != State::InPrompt {
            continue;
        }
        let job = change
            .sql()
            .query_row("SELECT id FROM job WHERE tag = ?1", params![tag], |row| {
                row.get(0).map(JobId)
            })
            .optional()?;
        let event = match job {
            Some(_) if given.effect == effect => continue,
            Some(job) if !jobs::never_started(change.sql(), job)? => Event::Read,
            Some(_) | None => Event::NeverRead,
        };
        message.state = moved(change, message, event, json!({}), now)?;
    }
    messages.retain(|message| message.state == State::Waiting);
    Ok(())
}

fn moved(
    change: &mut Change<'_>,
    message: &ToldMessage,
    event: Event,
    detail: serde_json::Value,
    now: Timestamp,
) -> Result<State, Error> {
    Ok(change.transition(
        message.id,
        message.state,
        event,
        TRACKER_ACTOR,
        "",
        detail,
        now,
    )?)
}

pub struct ToldMessages<'store> {
    store: &'store mut Store,
}

impl<'store> ToldMessages<'store> {
    pub fn new(store: &'store mut Store) -> ToldMessages<'store> {
        ToldMessages { store }
    }

    pub fn tell(
        &mut self,
        unit: UnitId,
        text: &str,
        acting: &Acting,
        now: Timestamp,
    ) -> Result<ToldMessage, Error> {
        check_message(text)?;
        let mut change = self.store.change()?;
        let stood = UnitStood::read(change.sql(), unit)?;
        let found = load(change.sql(), unit)?;
        let runs = matches!(
            found.state,
            machines::unit::State::Claimed | machines::unit::State::Landing
        ) && has_a_session(change.sql(), unit, found.attempt)?;
        if !runs {
            return Err(Error::NoSessionToTell {
                id: unit,
                state: found.state,
            });
        }
        let id: i64 = change.sql().query_row(
            "SELECT coalesce(max(subject), 0) + 1 FROM transition WHERE machine = ?1",
            params![State::NAME],
            |row| row.get(0),
        )?;
        let told = Told {
            unit: unit.0,
            text: text.to_owned(),
        };
        let state = change.transition(
            id,
            State::INITIAL,
            Event::Tell,
            acting.name(),
            acting.reason(),
            serde_json::to_value(told)?,
            now,
        )?;
        change.commit()?;
        log_owner_action(
            acting.name(),
            OwnerAction::Tell,
            acting.reason(),
            &[],
            &Stood::Unit(&stood),
        );
        Ok(ToldMessage {
            id,
            unit,
            text: text.to_owned(),
            told_by: acting.name().to_owned(),
            told_at: now,
            why: acting.reason().to_owned(),
            state,
            given: None,
        })
    }

    pub fn put_in_answer(
        &mut self,
        to: ToSession,
        tool: &str,
        now: Timestamp,
    ) -> Result<Vec<ToldMessage>, Error> {
        if not_given_yet(self.store.sql()?, to.unit)?.is_empty() {
            return Ok(Vec::new());
        }
        let mut change = self.store.change()?;
        if !still_reads_answers(change.sql(), to)? {
            return Ok(Vec::new());
        }
        let given_in = GivenIn::AnswerOf(tool.to_owned());
        let given = put(&mut change, to, &given_in, Event::Answer, now)?;
        change.commit()?;
        Ok(given)
    }

    pub fn put_in_prompt(
        &mut self,
        to: ToSession,
        job_tag: &str,
        now: Timestamp,
    ) -> Result<Vec<ToldMessage>, Error> {
        if not_given_yet(self.store.sql()?, to.unit)?.is_empty() {
            return Ok(Vec::new());
        }
        let mut change = self.store.change()?;
        let given_in = GivenIn::PromptOfJob(job_tag.to_owned());
        let given = put(&mut change, to, &given_in, Event::Prompt, now)?;
        change.commit()?;
        Ok(given)
    }

    pub fn prompt_was_read(
        &mut self,
        to: ToSession,
        read: bool,
        now: Timestamp,
    ) -> Result<(), Error> {
        let in_its_prompt = |message: &ToldMessage| {
            message.state == State::InPrompt
                && message
                    .given
                    .as_ref()
                    .is_some_and(|given| given.effect == to.effect)
        };
        if !not_given_yet(self.store.sql()?, to.unit)?
            .iter()
            .any(in_its_prompt)
        {
            return Ok(());
        }
        let mut change = self.store.change()?;
        let event = if read { Event::Read } else { Event::NeverRead };
        for message in not_given_yet(change.sql(), to.unit)? {
            if in_its_prompt(&message) {
                moved(&mut change, &message, event, json!({}), now)?;
            }
        }
        change.commit()?;
        Ok(())
    }
}

fn put(
    change: &mut Change<'_>,
    to: ToSession,
    given_in: &GivenIn,
    event: Event,
    now: Timestamp,
) -> Result<Vec<ToldMessage>, Error> {
    let mut messages = not_given_yet(change.sql(), to.unit)?;
    put_back_what_never_started(change, &mut messages, to.effect, now)?;
    for message in &mut messages {
        let detail = serde_json::to_value(Put {
            attempt: to.attempt,
            effect: to.effect,
            given_in: given_in.clone(),
        })?;
        message.state = moved(change, message, event, detail, now)?;
        message.given = Some(GivenTo {
            at: now,
            attempt: to.attempt,
            effect: to.effect,
            given_in: given_in.clone(),
        });
    }
    Ok(messages)
}
