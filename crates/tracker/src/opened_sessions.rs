use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::opened_session::{Event, State};
use os::Process;
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use serde::{Deserialize, Serialize};
use store::{Change, Store};
use strum::{Display, EnumString};

use crate::Error;

pub const SEEN_WRITTEN_EVERY: SignedDuration = SignedDuration::from_mins(1);
pub const SILENT_AFTER: SignedDuration = SignedDuration::from_mins(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, Serialize, Deserialize)]
#[strum(serialize_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ReachedBy {
    Hooks,
    Tools,
    Both,
}

impl ReachedBy {
    #[must_use]
    pub fn and(self, other: ReachedBy) -> ReachedBy {
        if self == other { self } else { ReachedBy::Both }
    }

    pub fn includes(self, other: ReachedBy) -> bool {
        self.and(other) == self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OpenedSessionId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedSession {
    pub id: OpenedSessionId,
    pub app: String,
    pub session: String,
    pub thread: Option<String>,
    pub checkout: PathBuf,
    pub state: State,
    pub reached_by: ReachedBy,
    pub started_at: Timestamp,
    pub seen_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub process: Option<Process>,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Reached<'a> {
    pub app: &'a str,
    pub session: &'a str,
    pub thread: Option<&'a str>,
    pub checkout: &'a Path,
    pub process: Option<Process>,
    pub parent: Option<&'a str>,
    pub by: ReachedBy,
}

#[derive(Debug, Clone, Copy)]
pub struct Identity<'a> {
    pub session: Option<&'a str>,
    pub thread: Option<&'a str>,
    pub process: Option<Process>,
}

impl<'a> Reached<'a> {
    pub fn identity(&self) -> Identity<'a> {
        Identity {
            session: Some(self.session),
            thread: self.thread,
            process: self.process,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerWas {
    Started,
    Called,
}

const COLUMNS: &str = "id, app, session, thread, checkout, state, reached_by, started_at, seen_at, ended_at, pid, process_started, parent";

struct OpenedRow {
    id: i64,
    app: String,
    session: String,
    thread: Option<String>,
    checkout: String,
    state: String,
    reached_by: String,
    started_at: i64,
    seen_at: i64,
    ended_at: Option<i64>,
    pid: Option<u32>,
    process_started: Option<i64>,
    parent: Option<String>,
}

impl OpenedRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<OpenedRow> {
        Ok(OpenedRow {
            id: row.get(0)?,
            app: row.get(1)?,
            session: row.get(2)?,
            thread: row.get(3)?,
            checkout: row.get(4)?,
            state: row.get(5)?,
            reached_by: row.get(6)?,
            started_at: row.get(7)?,
            seen_at: row.get(8)?,
            ended_at: row.get(9)?,
            pid: row.get(10)?,
            process_started: row.get(11)?,
            parent: row.get(12)?,
        })
    }

    fn into_opened(self) -> Result<OpenedSession, Error> {
        let corrupt = |column: &'static str, value: String| Error::CorruptOpenedSession {
            id: self.id,
            column,
            value,
        };
        let time = |column: &'static str, at: i64| {
            Timestamp::from_millisecond(at).map_err(|_| corrupt(column, at.to_string()))
        };
        Ok(OpenedSession {
            id: OpenedSessionId(self.id),
            state: self
                .state
                .parse()
                .map_err(|_| corrupt("state", self.state.clone()))?,
            reached_by: self
                .reached_by
                .parse()
                .map_err(|_| corrupt("reached_by", self.reached_by.clone()))?,
            started_at: time("started_at", self.started_at)?,
            seen_at: time("seen_at", self.seen_at)?,
            ended_at: self.ended_at.map(|at| time("ended_at", at)).transpose()?,
            process: self
                .pid
                .zip(self.process_started)
                .map(|(pid, started)| Process { pid, started }),
            app: self.app,
            session: self.session,
            thread: self.thread,
            parent: self.parent,
            checkout: PathBuf::from(self.checkout),
        })
    }
}

pub fn opened_session(
    conn: &Connection,
    app: &str,
    session: &str,
) -> Result<Option<OpenedSession>, Error> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM opened_session WHERE app = ?1 AND session = ?2"),
        params![app, session],
        OpenedRow::read,
    )
    .optional()?
    .map(OpenedRow::into_opened)
    .transpose()
}

pub fn opened_session_of(
    conn: &Connection,
    id: OpenedSessionId,
) -> Result<Option<OpenedSession>, Error> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM opened_session WHERE id = ?1"),
        [id.0],
        OpenedRow::read,
    )
    .optional()?
    .map(OpenedRow::into_opened)
    .transpose()
}

pub fn sessions_of_process(
    conn: &Connection,
    app: &str,
    process: Process,
) -> Result<Vec<String>, Error> {
    let mut sessions = conn.prepare_cached(
        "SELECT session FROM opened_session WHERE app = ?1 AND pid = ?2 AND process_started = ?3",
    )?;
    let sessions =
        sessions.query_map(params![app, process.pid, process.started], |row| row.get(0))?;
    Ok(sessions.collect::<Result<_, _>>()?)
}

pub fn a_hook_reached(
    conn: &Connection,
    app: &str,
    session: &str,
    process: Option<Process>,
) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM opened_session
           WHERE app = ?1 AND reached_by <> 'tools'
             AND (session = ?2 OR (pid = ?3 AND process_started = ?4)))",
        params![
            app,
            session,
            process.map(|process| process.pid),
            process.map(|process| process.started)
        ],
        |row| row.get(0),
    )?)
}

pub fn a_hook_reached_a_session_of_no_known_process(
    conn: &Connection,
    since: Timestamp,
) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM opened_session
           WHERE pid IS NULL AND reached_by <> 'tools' AND seen_at >= ?1)",
        [since.as_millisecond()],
        |row| row.get(0),
    )?)
}

pub fn session_that_started(
    conn: &Connection,
    of: &Identity<'_>,
    ancestors: &[Process],
    launched_by: &[String],
) -> Result<Option<String>, Error> {
    let in_its_process = match of.process {
        Some(process) => sessions_in(conn, process)?,
        None => Vec::new(),
    };
    if let Some(known) = in_its_process.iter().find_map(|found| found.parent.clone()) {
        return Ok(Some(known));
    }
    for ancestor in ancestors {
        let above = sessions_in(conn, *ancestor)?.into_iter().find(|found| {
            of.session != Some(found.session.as_str()) && found.thread.as_deref() == of.thread
        });
        if let Some(above) = above {
            return Ok(Some(above.session));
        }
    }
    let Some(session) = of.session else {
        return Ok(None);
    };
    let is_itself =
        |id: &str| id == session || in_its_process.iter().any(|found| found.session == id);
    Ok(launched_by.iter().rfind(|id| !is_itself(id)).cloned())
}

pub fn other_session_running_in_its_thread(
    conn: &Connection,
    reached: &Reached<'_>,
    still_runs: impl Fn(&Process) -> bool,
) -> Result<Option<String>, Error> {
    let Some(thread) = reached.thread else {
        return Ok(None);
    };
    let first_on_record = first_record_of(conn, reached)?;
    let of_the_thread = conn
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM opened_session AS other
             WHERE app = ?1 AND thread = ?2 AND session != ?3 AND parent IS NULL
               AND (state != 'ended' OR reached_by = 'tools')
               AND (?4 IS NULL OR id < ?4)
               AND (reached_by != 'hooks' OR NOT EXISTS (
                 SELECT 1 FROM opened_session AS earlier
                 WHERE earlier.app = other.app AND earlier.thread = other.thread
                   AND earlier.id < other.id
                   AND (earlier.pid != other.pid OR earlier.process_started != other.process_started)
                   AND (earlier.state != 'ended' OR earlier.reached_by = 'tools'
                        OR earlier.ended_at > other.started_at)))
             ORDER BY id DESC"
        ))?
        .query_map(
            params![reached.app, thread, reached.session, first_on_record],
            OpenedRow::read,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    for row in of_the_thread {
        let found = row.into_opened()?;
        let in_another_process = found
            .process
            .is_some_and(|process| reached.process != Some(process) && still_runs(&process));
        if in_another_process {
            return Ok(Some(found.session));
        }
    }
    Ok(None)
}

fn first_record_of(conn: &Connection, reached: &Reached<'_>) -> Result<Option<i64>, Error> {
    Ok(conn.query_row(
        "SELECT min(id) FROM opened_session
         WHERE app = ?1 AND (session = ?2 OR (pid = ?3 AND process_started = ?4))",
        params![
            reached.app,
            reached.session,
            reached.process.map(|process| process.pid),
            reached.process.map(|process| process.started)
        ],
        |row| row.get(0),
    )?)
}

fn sessions_in(conn: &Connection, process: Process) -> Result<Vec<OpenedSession>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM opened_session WHERE pid = ?1 AND process_started = ?2
         ORDER BY state = 'open' DESC, id DESC"
    ))?
    .query_map(params![process.pid, process.started], OpenedRow::read)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(OpenedRow::into_opened)
    .collect()
}

pub fn opened_sessions(conn: &Connection) -> Result<Vec<OpenedSession>, Error> {
    select(conn, "ORDER BY id")
}

fn select(conn: &Connection, which: &str) -> Result<Vec<OpenedSession>, Error> {
    conn.prepare_cached(&format!("SELECT {COLUMNS} FROM opened_session {which}"))?
        .query_map([], OpenedRow::read)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(OpenedRow::into_opened)
        .collect()
}

fn open_in(
    conn: &Connection,
    app: &str,
    process: Option<Process>,
) -> Result<Option<OpenedSession>, Error> {
    let Some(Process { pid, started }) = process else {
        return Ok(None);
    };
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM opened_session
             WHERE state = 'open' AND pid = ?1 AND process_started = ?2 AND app = ?3
             ORDER BY id DESC LIMIT 1"
        ),
        params![pid, started, app],
        OpenedRow::read,
    )
    .optional()?
    .map(OpenedRow::into_opened)
    .transpose()
}

fn move_to(
    change: &mut Change<'_>,
    found: &OpenedSession,
    event: Event,
    note: &str,
    now: Timestamp,
) -> Result<State, Error> {
    let to = change.transition(
        found.id.0,
        found.state,
        event,
        &found.app,
        note,
        serde_json::json!({ "session": found.session }),
        now,
    )?;
    change.sql().execute(
        "UPDATE opened_session SET state = ?2, ended_at = ?3 WHERE id = ?1",
        params![
            found.id.0,
            to.to_string(),
            (to == State::Ended).then(|| now.as_millisecond())
        ],
    )?;
    Ok(to)
}

pub struct OpenedSessions<'store> {
    store: &'store mut Store,
}

impl<'store> OpenedSessions<'store> {
    pub fn new(store: &'store mut Store) -> OpenedSessions<'store> {
        OpenedSessions { store }
    }

    pub fn hook_ran(
        &mut self,
        reached: &Reached<'_>,
        now: Timestamp,
    ) -> Result<OpenedSession, Error> {
        let change = self.store.change()?;
        match opened_session(change.sql(), reached.app, reached.session)? {
            Some(found) => see(change, found, reached, now),
            None => open(change, reached, now),
        }
    }

    pub fn server_was(
        &mut self,
        was: ServerWas,
        reached: &Reached<'_>,
        now: Timestamp,
    ) -> Result<Option<OpenedSession>, Error> {
        let change = self.store.change()?;
        let own = opened_session(change.sql(), reached.app, reached.session)?;
        let in_its_process = open_in(change.sql(), reached.app, reached.process)?;
        match (was, own, in_its_process) {
            (ServerWas::Started, None, _) | (ServerWas::Called, None, None) => {
                open(change, reached, now).map(Some)
            }
            (_, _, Some(current)) => see(change, current, reached, now).map(Some),
            (ServerWas::Called, Some(own), None) if own.state == State::Ended => Ok(None),
            (_, Some(own), None) => see(change, own, reached, now).map(Some),
        }
    }

    pub fn end(&mut self, app: &str, session: &str, now: Timestamp) -> Result<(), Error> {
        self.end_if(app, session, "the app ended it", now, |_| true)
    }

    pub fn server_left(&mut self, app: &str, session: &str, now: Timestamp) -> Result<(), Error> {
        let note = "its server ended, and no hook ever reached it to say more";
        self.end_if(app, session, note, now, |found| {
            found.reached_by == ReachedBy::Tools
        })
    }

    fn end_if(
        &mut self,
        app: &str,
        session: &str,
        note: &str,
        now: Timestamp,
        ends: impl FnOnce(&OpenedSession) -> bool,
    ) -> Result<(), Error> {
        let mut change = self.store.change()?;
        if let Some(found) = opened_session(change.sql(), app, session)?
            && found.state != State::Ended
            && ends(&found)
        {
            move_to(&mut change, &found, Event::End, note, now)?;
            change.commit()?;
        }
        Ok(())
    }

    pub fn give_up_the_gone(
        &mut self,
        still_runs: impl Fn(&Process) -> bool,
        now: Timestamp,
    ) -> Result<Vec<OpenedSession>, Error> {
        let mut change = self.store.change()?;
        let mut gone = select(
            change.sql(),
            "WHERE state = 'open' AND pid IS NOT NULL ORDER BY id",
        )?;
        gone.retain(|found| {
            now.duration_since(found.seen_at) >= SILENT_AFTER
                && found.process.is_some_and(|process| !still_runs(&process))
        });
        if gone.is_empty() {
            return Ok(gone);
        }
        for found in &mut gone {
            let note = "it went silent and its process is gone";
            found.state = move_to(&mut change, found, Event::GoSilent, note, now)?;
        }
        change.commit()?;
        Ok(gone)
    }
}

fn open(change: Change<'_>, reached: &Reached<'_>, now: Timestamp) -> Result<OpenedSession, Error> {
    let at = now.as_millisecond();
    let opened = change
        .sql()
        .query_row(
            &format!(
                "INSERT INTO opened_session
                   (app, session, thread, checkout, state, reached_by, started_at, seen_at, pid, process_started, parent)
                 VALUES (:app, :session, :thread, :checkout, :state, :by, :at, :at, :pid, :process_started, :parent)
                 RETURNING {COLUMNS}"
            ),
            named_params! {
                ":app": reached.app,
                ":session": reached.session,
                ":thread": reached.thread,
                ":checkout": reached.checkout.to_string_lossy(),
                ":state": State::INITIAL.to_string(),
                ":by": reached.by.to_string(),
                ":at": at,
                ":pid": reached.process.map(|process| process.pid),
                ":process_started": reached.process.map(|process| process.started),
                ":parent": reached.parent,
            },
            OpenedRow::read,
        )?
        .into_opened()?;
    change.commit()?;
    tracing::info!(
        name: "opened_session.opened",
        machine = State::NAME,
        id = opened.id.0,
        app = opened.app,
        session = opened.session,
        thread = opened.thread,
        parent = opened.parent,
        checkout = %opened.checkout.display(),
        reached_by = %opened.reached_by,
        "opened_session.opened"
    );
    Ok(opened)
}

fn see(
    mut change: Change<'_>,
    found: OpenedSession,
    reached: &Reached<'_>,
    now: Timestamp,
) -> Result<OpenedSession, Error> {
    let mut seen = found.clone();
    let same_server_since_it_opened = reached.by == ReachedBy::Tools
        && found.state == State::Open
        && found.process == reached.process;
    if !same_server_since_it_opened {
        seen.checkout = reached.checkout.to_path_buf();
    }
    if found.state != State::Open {
        seen.state = move_to(
            &mut change,
            &found,
            Event::Return,
            "it was heard again",
            now,
        )?;
        seen.ended_at = None;
    }
    seen.reached_by = found.reached_by.and(reached.by);
    seen.process = reached.process.or(found.process);
    let parent = reached.parent.map(str::to_owned);
    seen.parent = if seen.process == found.process {
        found.parent.clone().or(parent)
    } else {
        parent
    }
    .filter(|parent| *parent != seen.session);
    seen.thread = reached
        .thread
        .map(str::to_owned)
        .or_else(|| found.thread.clone());
    if now.duration_since(found.seen_at) >= SEEN_WRITTEN_EVERY {
        seen.seen_at = now;
    }
    if seen == found {
        return Ok(found);
    }
    change.sql().execute(
        "UPDATE opened_session
         SET reached_by = :by, thread = :thread, checkout = :checkout, seen_at = :seen_at, pid = :pid, process_started = :process_started, parent = :parent
         WHERE id = :id",
        named_params! {
            ":id": seen.id.0,
            ":by": seen.reached_by.to_string(),
            ":thread": seen.thread,
            ":checkout": seen.checkout.to_string_lossy(),
            ":seen_at": seen.seen_at.as_millisecond(),
            ":pid": seen.process.map(|process| process.pid),
            ":process_started": seen.process.map(|process| process.started),
            ":parent": seen.parent,
        },
    )?;
    change.commit()?;
    Ok(seen)
}
