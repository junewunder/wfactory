use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use os::Observed;
use rusqlite::{Connection, OptionalExtension, params};

use machines::Machine;
use machines::job::State;

use crate::{Error, Job, JobId, decide};

pub const SEEN_EVENT: &str = "job.seen";
pub const FOLLOWED_EVENT: &str = "job.followed";
pub const FOLLOWING_LAPSES: SignedDuration = SignedDuration::from_mins(1);
const MEMORY_MINUTE_SECONDS: i64 = 60;
const MEMORY_RISE_WRITTEN: u64 = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reads {
    pub count: u64,
    pub slowest: Duration,
}

impl Reads {
    pub fn add(&mut self, took: Duration) {
        self.count += 1;
        self.slowest = self.slowest.max(took);
    }

    pub fn slowest_ms(&self) -> u64 {
        u64::try_from(self.slowest.as_millis()).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, Copy)]
struct Minute {
    minute: i64,
    most: u64,
    written: u64,
}

struct Followed {
    reads: Reads,
    last_read: Timestamp,
    memory: Option<Minute>,
}

type Key = (String, i64);

static FOLLOWED: Mutex<BTreeMap<Key, Followed>> = Mutex::new(BTreeMap::new());

fn store_of(conn: &Connection) -> String {
    conn.path().unwrap_or_default().to_owned()
}

pub fn memory_minute(at: Timestamp) -> i64 {
    at.as_second().div_euclid(MEMORY_MINUTE_SECONDS)
}

pub(crate) fn read(
    conn: &Connection,
    job: &Job,
    observed: &Observed,
    took: Duration,
    now: Timestamp,
) -> Result<(), Error> {
    let in_use = match observed {
        Observed::Running {
            memory_in_use: Some(bytes),
            ..
        } => Some(*bytes),
        _ => None,
    };
    let mut writes = Vec::new();
    let store = store_of(conn);
    let lapsed: Vec<i64> = {
        let mut all = FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner);
        let lapsed = all
            .iter()
            .filter(|((of, id), followed)| {
                *of == store
                    && *id != job.id.0
                    && now.duration_since(followed.last_read) > FOLLOWING_LAPSES
            })
            .map(|((_, id), _)| *id)
            .collect();
        let followed = all.entry((store, job.id.0)).or_insert(Followed {
            reads: Reads::default(),
            last_read: now,
            memory: None,
        });
        followed.reads.add(took);
        followed.last_read = now;
        if let Some(bytes) = in_use {
            for (minute, bytes) in kept_memory(&mut followed.memory, memory_minute(now), bytes) {
                writes.push((minute, bytes));
            }
        }
        lapsed
    };
    for id in lapsed {
        if let Err(error) = stop_if_ended(conn, JobId(id)) {
            unrecorded(JobId(id), &error);
        }
    }
    for (minute, bytes) in writes {
        keep_memory(conn, job.id, minute, bytes)?;
    }
    let seen = decide::seen(observed);
    let last: Option<String> = conn.query_row(
        "SELECT seen FROM job WHERE id = ?1",
        params![job.id.0],
        |row| row.get(0),
    )?;
    if last.as_deref() != Some(seen.as_str()) {
        conn.execute(
            "UPDATE job SET seen = ?1 WHERE id = ?2",
            params![seen, job.id.0],
        )?;
        tracing::debug!(
            name: "job.seen",
            id = job.id.0,
            name = job.name.as_str(),
            seen,
            took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            "job.seen"
        );
    }
    Ok(())
}

fn kept_memory(memory: &mut Option<Minute>, minute: i64, bytes: u64) -> Vec<(i64, u64)> {
    let mut writes = Vec::new();
    match memory {
        Some(kept) if kept.minute == minute => {
            kept.most = kept.most.max(bytes);
            if kept.most > kept.written + kept.written / MEMORY_RISE_WRITTEN {
                kept.written = kept.most;
                writes.push((minute, kept.most));
            }
        }
        _ => {
            if let Some(kept) = memory.filter(|kept| kept.most > kept.written) {
                writes.push((kept.minute, kept.most));
            }
            *memory = Some(Minute {
                minute,
                most: bytes,
                written: bytes,
            });
            writes.push((minute, bytes));
        }
    }
    writes
}

fn keep_memory(conn: &Connection, job: JobId, minute: i64, bytes: u64) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO job_memory (job, minute, most) VALUES (?1, ?2, ?3)
         ON CONFLICT (job, minute) DO UPDATE SET most = max(most, excluded.most)",
        params![job.0, minute, i64::try_from(bytes).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

pub(crate) fn unrecorded(job: JobId, error: &Error) {
    tracing::warn!(
        name: "job.read_unrecorded",
        id = job.0,
        why = %error,
        "job.read_unrecorded"
    );
}

fn stop_if_ended(conn: &Connection, job: JobId) -> Result<(), Error> {
    let state: Option<String> = conn
        .query_row(
            "SELECT state FROM job WHERE id = ?1",
            params![job.0],
            |row| row.get(0),
        )
        .optional()?;
    let ended = state
        .as_deref()
        .is_none_or(|state| state.parse::<State>().is_ok_and(|state| state.is_final()));
    if ended { stop(conn, job) } else { Ok(()) }
}

pub(crate) fn stop(conn: &Connection, job: JobId) -> Result<(), Error> {
    let followed = FOLLOWED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&(store_of(conn), job.0));
    match followed {
        Some(followed) => end_following(conn, job, followed),
        None => Ok(()),
    }
}

fn end_following(conn: &Connection, job: JobId, followed: Followed) -> Result<(), Error> {
    if let Some(kept) = followed.memory.filter(|kept| kept.most > kept.written) {
        keep_memory(conn, job, kept.minute, kept.most)?;
    }
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT name, state FROM job WHERE id = ?1",
            params![job.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (name, state) = row.unwrap_or_default();
    tracing::info!(
        name: "job.followed",
        id = job.0,
        name,
        state,
        reads = followed.reads.count,
        slowest_ms = followed.reads.slowest_ms(),
        "job.followed"
    );
    Ok(())
}
