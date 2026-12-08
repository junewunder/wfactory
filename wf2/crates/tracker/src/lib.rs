#![deny(clippy::print_stdout, clippy::print_stderr)]

mod error;
mod types;

use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::task::{Event, State, after_handback};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;
use store::{Change, Store};

pub use crate::error::Error;
pub use crate::types::{Claim, Task, TaskId, Transition, Wait};

pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const TRACKER_ACTOR: &str = "tracker";
pub const OWNER_ACTOR: &str = "owner";
pub const LEASE_EXPIRED: &str = "lease expired";

pub struct Tracker<'store> {
    store: &'store mut Store,
    max_attempts: u32,
}

struct Hold {
    holder: String,
    until: Timestamp,
}

impl<'store> Tracker<'store> {
    pub fn new(store: &'store mut Store) -> Tracker<'store> {
        Tracker {
            store,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }

    pub fn with_max_attempts(mut self, max_attempts: u32) -> Tracker<'store> {
        self.max_attempts = max_attempts;
        self
    }

    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    fn begin(&mut self) -> Result<Change<'_>, Error> {
        Ok(self.store.change()?)
    }

    pub fn add(
        &mut self,
        title: &str,
        body: &str,
        kind: &str,
        now: Timestamp,
    ) -> Result<TaskId, Error> {
        if title.is_empty() {
            return Err(Error::EmptyTitle);
        }
        if kind.is_empty() {
            return Err(Error::EmptyKind);
        }
        let change = self.begin()?;
        change.sql().execute(
            "INSERT INTO task (title, body, kind, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                title,
                body,
                kind,
                State::INITIAL.to_string(),
                now.as_millisecond()
            ],
        )?;
        let id = TaskId(change.sql().last_insert_rowid());
        change.commit()?;
        tracing::info!(name: "task.added", machine = State::NAME, id = id.0, title, kind, "task.added");
        Ok(id)
    }

    pub fn claim(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Result<Claim, Wait>, Error> {
        let until = lease_until(now, ttl)?;
        let max_attempts = self.max_attempts;
        let mut change = self.begin()?;
        let lapsed: Vec<(i64, i64)> = change
            .sql()
            .prepare(
                "SELECT id, attempt FROM task WHERE state = 'claimed' AND lease_until <= ?1 ORDER BY id",
            )?
            .query_map(params![now.as_millisecond()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        for (id, attempt) in lapsed {
            let id = TaskId(id);
            let attempt = count(id, "attempt", attempt)?;
            let event = match after_handback(attempt, max_attempts) {
                Event::Escalate => Event::Escalate,
                _ => Event::Expire,
            };
            apply(
                &mut change,
                id,
                event,
                TRACKER_ACTOR,
                LEASE_EXPIRED,
                now,
                None,
            )?;
        }
        let next: Option<i64> = change
            .sql()
            .query_row(
                "SELECT id FROM task WHERE state = 'queued' ORDER BY id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let outcome = match next {
            None => Err(Wait::Empty),
            Some(id) => {
                let hold = Hold {
                    holder: holder.to_owned(),
                    until,
                };
                let task = apply(
                    &mut change,
                    TaskId(id),
                    Event::Claim,
                    holder,
                    "",
                    now,
                    Some(hold),
                )?;
                Ok(Claim {
                    attempt: task.attempt,
                    task,
                })
            }
        };
        change.commit()?;
        Ok(outcome)
    }

    pub fn renew(
        &mut self,
        id: TaskId,
        attempt: u32,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Task, Error> {
        let until = lease_until(now, ttl)?;
        let mut change = self.begin()?;
        let (task, holder) = fenced(change.sql(), id, attempt, now)?;
        let hold = Hold {
            holder: holder.clone(),
            until,
        };
        let task = apply(
            &mut change,
            task.id,
            Event::Renew,
            &holder,
            "",
            now,
            Some(hold),
        )?;
        change.commit()?;
        Ok(task)
    }

    pub fn finish(
        &mut self,
        id: TaskId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<Task, Error> {
        self.hand_back(id, attempt, |_| Event::Finish, note, now)
    }

    pub fn release(
        &mut self,
        id: TaskId,
        attempt: u32,
        reason: &str,
        now: Timestamp,
    ) -> Result<Task, Error> {
        let max_attempts = self.max_attempts;
        self.hand_back(
            id,
            attempt,
            |task| after_handback(task.attempt, max_attempts),
            reason,
            now,
        )
    }

    pub fn escalate(
        &mut self,
        id: TaskId,
        attempt: u32,
        reason: &str,
        now: Timestamp,
    ) -> Result<Task, Error> {
        self.hand_back(id, attempt, |_| Event::Escalate, reason, now)
    }

    fn hand_back(
        &mut self,
        id: TaskId,
        attempt: u32,
        pick: impl FnOnce(&Task) -> Event,
        note: &str,
        now: Timestamp,
    ) -> Result<Task, Error> {
        let mut change = self.begin()?;
        let (task, holder) = fenced(change.sql(), id, attempt, now)?;
        let event = pick(&task);
        let task = apply(&mut change, task.id, event, &holder, note, now, None)?;
        change.commit()?;
        Ok(task)
    }

    pub fn requeue(&mut self, id: TaskId, note: &str, now: Timestamp) -> Result<Task, Error> {
        self.owner(id, Event::Requeue, note, now)
    }

    pub fn park(&mut self, id: TaskId, note: &str, now: Timestamp) -> Result<Task, Error> {
        self.owner(id, Event::Park, note, now)
    }

    pub fn unpark(&mut self, id: TaskId, note: &str, now: Timestamp) -> Result<Task, Error> {
        self.owner(id, Event::Unpark, note, now)
    }

    pub fn drop_task(&mut self, id: TaskId, note: &str, now: Timestamp) -> Result<Task, Error> {
        self.owner(id, Event::Drop, note, now)
    }

    fn owner(
        &mut self,
        id: TaskId,
        event: Event,
        note: &str,
        now: Timestamp,
    ) -> Result<Task, Error> {
        let mut change = self.begin()?;
        let task = apply(&mut change, id, event, OWNER_ACTOR, note, now, None)?;
        change.commit()?;
        Ok(task)
    }

    pub fn list(&self, state: Option<State>) -> Result<Vec<Task>, Error> {
        let conn = self.store.sql();
        let rows: Vec<TaskRow> = match state {
            Some(state) => conn
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM task WHERE state = ?1 ORDER BY id"
                ))?
                .query_map(params![state.to_string()], TaskRow::read)?
                .collect::<Result<_, _>>()?,
            None => conn
                .prepare(&format!("SELECT {TASK_COLUMNS} FROM task ORDER BY id"))?
                .query_map([], TaskRow::read)?
                .collect::<Result<_, _>>()?,
        };
        rows.into_iter().map(TaskRow::into_task).collect()
    }

    pub fn held_by(&self, holder: &str, now: Timestamp) -> Result<Vec<Claim>, Error> {
        let rows: Vec<TaskRow> = self
            .store
            .sql()
            .prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM task WHERE state = 'claimed' AND holder = ?1 AND lease_until > ?2 ORDER BY id"
            ))?
            .query_map(params![holder, now.as_millisecond()], TaskRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|row| {
                let task = row.into_task()?;
                Ok(Claim {
                    attempt: task.attempt,
                    task,
                })
            })
            .collect()
    }

    pub fn show(&self, id: TaskId) -> Result<(Task, Vec<Transition>), Error> {
        let task = load(self.store.sql(), id)?;
        let transitions = self
            .store
            .transitions(State::NAME, id.0)?
            .into_iter()
            .map(|row| typed_transition(id, row))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((task, transitions))
    }
}

fn lease_until(now: Timestamp, ttl: SignedDuration) -> Result<Timestamp, Error> {
    if ttl <= SignedDuration::ZERO {
        return Err(Error::BadTtl { ttl });
    }
    let until = now.checked_add(ttl).map_err(|_| Error::BadTtl { ttl })?;
    Timestamp::from_millisecond(until.as_millisecond()).map_err(|_| Error::BadTtl { ttl })
}

pub fn fence(conn: &Connection, id: TaskId, attempt: u32, now: Timestamp) -> Result<Task, Error> {
    fenced(conn, id, attempt, now).map(|(task, _)| task)
}

fn fenced(
    tx: &Connection,
    id: TaskId,
    attempt: u32,
    now: Timestamp,
) -> Result<(Task, String), Error> {
    let task = load(tx, id)?;
    match (&task.holder, task.state, task.lease_until) {
        (Some(holder), State::Claimed, Some(until)) if task.attempt == attempt => {
            if until > now {
                let holder = holder.clone();
                Ok((task, holder))
            } else {
                Err(Error::LeaseLapsed { id, attempt, until })
            }
        }
        _ => Err(Error::Stale {
            id,
            attempt,
            current: task.attempt,
            state: task.state,
        }),
    }
}

fn apply(
    change: &mut Change<'_>,
    id: TaskId,
    event: Event,
    actor: &str,
    note: &str,
    now: Timestamp,
    hold: Option<Hold>,
) -> Result<Task, Error> {
    let before = load(change.sql(), id)?;
    let attempt = match event {
        Event::Claim => before.attempt.saturating_add(1),
        _ => before.attempt,
    };
    let to = change.transition(
        id.0,
        before.state,
        event,
        actor,
        note,
        json!({ ATTEMPT: attempt }),
        now,
    )?;
    let (holder, lease_until) = match (to, hold) {
        (State::Claimed, Some(hold)) => (Some(hold.holder), Some(hold.until)),
        (State::Claimed, None) => return Err(Error::ClaimWithoutLease { id, event }),
        _ => (None, None),
    };
    change.sql().execute(
        "UPDATE task SET state = ?1, attempt = ?2, holder = ?3, lease_until = ?4 WHERE id = ?5",
        params![
            to.to_string(),
            attempt,
            holder,
            lease_until.map(Timestamp::as_millisecond),
            id.0
        ],
    )?;
    Ok(Task {
        state: to,
        attempt,
        holder,
        lease_until,
        ..before
    })
}

const ATTEMPT: &str = "attempt";

const TASK_COLUMNS: &str = "id, title, body, kind, state, attempt, holder, lease_until, created_at";

fn load(conn: &Connection, id: TaskId) -> Result<Task, Error> {
    conn.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM task WHERE id = ?1"),
        params![id.0],
        TaskRow::read,
    )
    .optional()?
    .ok_or(Error::NoSuchTask(id))?
    .into_task()
}

struct TaskRow {
    id: i64,
    title: String,
    body: String,
    kind: String,
    state: String,
    attempt: i64,
    holder: Option<String>,
    lease_until: Option<i64>,
    created_at: i64,
}

impl TaskRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<TaskRow> {
        Ok(TaskRow {
            id: row.get(0)?,
            title: row.get(1)?,
            body: row.get(2)?,
            kind: row.get(3)?,
            state: row.get(4)?,
            attempt: row.get(5)?,
            holder: row.get(6)?,
            lease_until: row.get(7)?,
            created_at: row.get(8)?,
        })
    }

    fn into_task(self) -> Result<Task, Error> {
        let id = TaskId(self.id);
        Ok(Task {
            id,
            state: parse(id, "state", &self.state)?,
            attempt: count(id, "attempt", self.attempt)?,
            lease_until: self
                .lease_until
                .map(|ms| timestamp(id, "lease_until", ms))
                .transpose()?,
            created_at: timestamp(id, "created_at", self.created_at)?,
            title: self.title,
            body: self.body,
            kind: self.kind,
            holder: self.holder,
        })
    }
}

fn typed_transition(task: TaskId, row: store::Transition) -> Result<Transition, Error> {
    let attempt = row
        .detail
        .get(ATTEMPT)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| Error::Corrupt {
            id: task,
            column: "transition.detail",
            value: row.detail.to_string(),
        })?;
    Ok(Transition {
        id: row.id,
        task,
        at: row.at,
        from: parse(task, "transition.from_state", &row.from)?,
        event: parse(task, "transition.event", &row.event)?,
        to: parse(task, "transition.to_state", &row.to)?,
        attempt: count(task, "transition.detail", attempt)?,
        actor: row.actor,
        note: row.note,
    })
}

fn parse<T: FromStr>(id: TaskId, column: &'static str, value: &str) -> Result<T, Error> {
    value.parse().map_err(|_| Error::Corrupt {
        id,
        column,
        value: value.to_owned(),
    })
}

fn count(id: TaskId, column: &'static str, value: i64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Corrupt {
        id,
        column,
        value: value.to_string(),
    })
}

fn timestamp(id: TaskId, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::Corrupt {
        id,
        column,
        value: ms.to_string(),
    })
}
