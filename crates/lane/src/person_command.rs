use std::path::PathBuf;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::person_command::{Event, State};
use os::Process;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;
use store::Store;
use tracker::OWNER_ACTOR;

use crate::Error;
use crate::check_by_eye::in_one_line;
use crate::owner::OwnerScope;
use crate::tools::{Budget, CheckRunner, SESSION_ACTOR};

pub const RUN_BY_PERSON_TOOL: &str = "run_by_person";
pub const RUN_BY_PERSON_COMMAND: &str = "run-by-person";
pub const A_PERSON_ANSWERS_WITHIN: SignedDuration = SignedDuration::from_hours(24);

const WF_ACTOR: &str = "wf";
const TERMINAL_GONE: &str =
    "its terminal was closed, or what ran it there was stopped, before it ended";
const COLUMNS: &str = "id, session, reason, command, dir, state, expires_at, pid, process_started, began_at, exit_code, why, ended_at";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonCommandStands {
    Asked { until: Timestamp },
    Running { since: Timestamp },
    Exited { code: i32, took: SignedDuration },
    EndedWithoutResult { why: String },
    Declined,
    Withdrawn,
    Expired,
}

impl std::fmt::Display for PersonCommandStands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PersonCommandStands::Asked { until } => {
                write!(f, "it waits for a person's yes or no until {until}")
            }
            PersonCommandStands::Running { since } => {
                write!(
                    f,
                    "a person said yes, and it has run in their terminal since {since}"
                )
            }
            PersonCommandStands::Exited { code, took } => {
                write!(
                    f,
                    "a person ran it, and it exited with code {code} after {took:#}"
                )
            }
            PersonCommandStands::EndedWithoutResult { why } => write!(
                f,
                "a person said yes, and it ended without a result: {why}. How far it got is not known"
            ),
            PersonCommandStands::Declined => write!(f, "the person said no, and it did not run"),
            PersonCommandStands::Withdrawn => {
                write!(f, "the session withdrew it, and it did not run")
            }
            PersonCommandStands::Expired => {
                write!(f, "nobody answered it in time, and it did not run")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonCommand {
    pub id: i64,
    pub reason: String,
    pub command: String,
    pub dir: PathBuf,
    pub stands: PersonCommandStands,
    session: String,
    state: State,
    process: Option<Process>,
}

impl PersonCommand {
    pub fn is_settled(&self) -> bool {
        self.state.is_final()
    }

    pub fn gives_the_reason(&self, reason: &str) -> bool {
        self.reason == in_one_line(reason)
    }

    fn read(row: &Row<'_>) -> rusqlite::Result<PersonCommand> {
        let time = |column: usize| -> rusqlite::Result<Timestamp> {
            Ok(row
                .get::<_, Option<i64>>(column)?
                .and_then(|at| Timestamp::from_millisecond(at).ok())
                .unwrap_or_default())
        };
        let state = State::from_str(&row.get::<_, String>(5)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let pid: Option<u32> = row.get(7)?;
        let started: Option<i64> = row.get(8)?;
        let code: Option<i32> = row.get(10)?;
        let stands = match (state, code) {
            (State::Asked, _) => PersonCommandStands::Asked { until: time(6)? },
            (State::Running, _) => PersonCommandStands::Running { since: time(9)? },
            (State::Ended, Some(code)) => PersonCommandStands::Exited {
                code,
                took: time(12)?.duration_since(time(9)?).max(SignedDuration::ZERO),
            },
            (State::Ended, None) => PersonCommandStands::EndedWithoutResult {
                why: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
            },
            (State::Declined, _) => PersonCommandStands::Declined,
            (State::Withdrawn, _) => PersonCommandStands::Withdrawn,
            (State::Expired, _) => PersonCommandStands::Expired,
        };
        Ok(PersonCommand {
            id: row.get(0)?,
            session: row.get(1)?,
            reason: row.get(2)?,
            command: row.get(3)?,
            dir: PathBuf::from(row.get::<_, String>(4)?),
            stands,
            state,
            process: pid
                .zip(started)
                .map(|(pid, started)| Process { pid, started }),
        })
    }

    fn load(sql: &Connection, id: i64) -> Result<PersonCommand, Error> {
        sql.query_row(
            &format!("SELECT {COLUMNS} FROM person_command WHERE id = ?1"),
            params![id],
            PersonCommand::read,
        )
        .optional()?
        .ok_or(Error::NoSuchPersonCommand { request: id })
    }

    fn overtaken_by(&self, now: Timestamp) -> Option<Moves<'static>> {
        match (&self.stands, self.process) {
            (PersonCommandStands::Asked { until }, _) if *until <= now => {
                Some(Moves::plain(Event::NobodyAnswered, WF_ACTOR))
            }
            (PersonCommandStands::Running { .. }, Some(process)) if !process.still_runs() => {
                Some(Moves {
                    why: Some(TERMINAL_GONE),
                    ..Moves::plain(Event::EndWithoutResult, WF_ACTOR)
                })
            }
            _ => None,
        }
    }
}

struct Moves<'a> {
    event: Event,
    by: &'a str,
    process: Option<Process>,
    code: Option<i32>,
    why: Option<&'a str>,
}

impl<'a> Moves<'a> {
    fn plain(event: Event, by: &'a str) -> Moves<'a> {
        Moves {
            event,
            by,
            process: None,
            code: None,
            why: None,
        }
    }

    fn apply(self, store: &mut Store, id: i64, now: Timestamp) -> Result<PersonCommand, Error> {
        let mut change = store.change()?;
        let found = PersonCommand::load(change.sql(), id)?;
        if found.state.on(self.event).is_none() {
            return Err(Error::PersonCommandStands {
                request: id,
                stands: found.stands.to_string(),
            });
        }
        let to = change.transition(
            id,
            found.state,
            self.event,
            self.by,
            self.why.unwrap_or_default(),
            json!({ "session": found.session, "exit_code": self.code }),
            now,
        )?;
        let at = now.as_millisecond();
        change.sql().execute(
            "UPDATE person_command SET state = ?2, pid = COALESCE(pid, ?3),
               process_started = COALESCE(process_started, ?4),
               began_at = COALESCE(began_at, ?5), ended_at = ?6, exit_code = ?7, why = ?8
             WHERE id = ?1",
            params![
                id,
                to.to_string(),
                self.process.map(|process| process.pid),
                self.process.map(|process| process.started),
                (to == State::Running).then_some(at),
                to.is_final().then_some(at),
                self.code,
                self.why
            ],
        )?;
        let moved = PersonCommand::load(change.sql(), id)?;
        change.commit()?;
        Ok(moved)
    }
}

fn settled(store: &mut Store, id: i64, now: Timestamp) -> Result<PersonCommand, Error> {
    let found = PersonCommand::load(store.sql()?, id)?;
    let Some(moves) = found.overtaken_by(now) else {
        return Ok(found);
    };
    match moves.apply(store, id, now) {
        Err(Error::PersonCommandStands { .. }) => PersonCommand::load(store.sql()?, id),
        settled => settled,
    }
}

fn hides_from_the_eye(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

fn shown_whole(what: &'static str, text: &str) -> Result<String, Error> {
    if text.trim().is_empty() {
        return Err(Error::PersonCommandLacks { what });
    }
    match text.chars().find(|c| hides_from_the_eye(*c)) {
        Some(c) => Err(Error::PersonCannotSee {
            what,
            hidden: c.escape_unicode().to_string(),
        }),
        None => Ok(text.trim().to_owned()),
    }
}

pub enum PersonCommandEnd<'a> {
    Exited(i32),
    WithoutResult(&'a str),
}

pub fn person_command(
    store: &mut Store,
    request: i64,
    now: Timestamp,
) -> Result<PersonCommand, Error> {
    settled(store, request, now)
}

pub fn person_said_no(
    store: &mut Store,
    request: i64,
    now: Timestamp,
) -> Result<PersonCommand, Error> {
    settled(store, request, now)?;
    Moves::plain(Event::SayNo, OWNER_ACTOR).apply(store, request, now)
}

pub fn person_said_yes(
    store: &mut Store,
    request: i64,
    runs_in: u32,
    now: Timestamp,
) -> Result<PersonCommand, Error> {
    settled(store, request, now)?;
    Moves {
        process: Process::running(runs_in),
        ..Moves::plain(Event::SayYes, OWNER_ACTOR)
    }
    .apply(store, request, now)
}

pub fn person_command_ended(
    store: &mut Store,
    request: i64,
    ended: &PersonCommandEnd<'_>,
    now: Timestamp,
) -> Result<PersonCommand, Error> {
    match ended {
        PersonCommandEnd::Exited(code) => Moves {
            code: Some(*code),
            ..Moves::plain(Event::Exit, OWNER_ACTOR)
        },
        PersonCommandEnd::WithoutResult(why) => Moves {
            why: Some(why),
            ..Moves::plain(Event::EndWithoutResult, OWNER_ACTOR)
        },
    }
    .apply(store, request, now)
}

impl OwnerScope {
    pub fn ask_a_person_to_run(
        &self,
        store: &mut Store,
        (command, reason): (&str, &str),
        now: Timestamp,
    ) -> Result<PersonCommand, Error> {
        let command = shown_whole("command", command)?;
        let reason = shown_whole("reason", &in_one_line(reason))?;
        let dir = shown_whole("folder", &self.checkout.to_string_lossy())?;
        let same = store
            .sql()?
            .query_row(
                "SELECT id FROM person_command
                 WHERE session IN (SELECT value FROM json_each(?1)) AND command = ?2 AND dir = ?3
                   AND ended_at IS NULL ORDER BY id DESC LIMIT 1",
                params![self.names_in_json()?, command, dir],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(same) = same {
            let same = settled(store, same, now)?;
            if !same.is_settled() {
                return Ok(same);
            }
        }
        let change = store.change()?;
        change.sql().execute(
            "INSERT INTO person_command (session, reason, command, dir, state, asked_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                self.session_name(),
                reason,
                command,
                dir,
                State::INITIAL.to_string(),
                now.as_millisecond(),
                now.saturating_add(A_PERSON_ANSWERS_WITHIN)
                    .unwrap_or(Timestamp::MAX)
                    .as_millisecond()
            ],
        )?;
        let asked = PersonCommand::load(change.sql(), change.sql().last_insert_rowid())?;
        change.commit()?;
        tracing::info!(
            name: "person_command.asked",
            owner_session = self.server,
            request = asked.id,
            "person_command.asked"
        );
        Ok(asked)
    }

    fn names_in_json(&self) -> Result<String, Error> {
        Ok(serde_json::to_string(&self.session_names())?)
    }

    fn its_person_command(
        &self,
        store: &mut Store,
        request: i64,
        now: Timestamp,
    ) -> Result<PersonCommand, Error> {
        let found = settled(store, request, now)?;
        if self.session_names().contains(&found.session.as_str()) {
            Ok(found)
        } else {
            Err(Error::NoSuchPersonCommand { request })
        }
    }

    pub fn wait_for_a_person(
        &self,
        runner: &mut CheckRunner<'_>,
        request: i64,
        wait: SignedDuration,
    ) -> Result<PersonCommand, Error> {
        let budget = Budget::start(runner.clock, wait);
        loop {
            let found = self.its_person_command(runner.store, request, runner.clock.now())?;
            let left = budget.left(runner.clock);
            if found.is_settled() || left.is_zero() {
                return Ok(found);
            }
            runner.clock.sleep(runner.poll.min(left));
        }
    }

    pub fn withdraw_from_a_person(
        &self,
        store: &mut Store,
        request: i64,
        now: Timestamp,
    ) -> Result<PersonCommand, Error> {
        self.its_person_command(store, request, now)?;
        Moves::plain(Event::Withdraw, SESSION_ACTOR).apply(store, request, now)
    }
}
