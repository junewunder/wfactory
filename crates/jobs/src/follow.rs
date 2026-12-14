use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::Timestamp;
use os::Observed;
use rusqlite::{Connection, params};

use crate::{Error, Job, decide};

pub const SEEN_EVENT: &str = "job.seen";
pub const FOLLOWED_EVENT: &str = "job.followed";
pub const MEMORY_MINUTE_SECONDS: i64 = 60;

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

#[derive(Default)]
struct Followed {
    reads: Reads,
    kept: Option<(i64, u64)>,
}

type Key = (String, i64);

static FOLLOWED: Mutex<BTreeMap<Key, Followed>> = Mutex::new(BTreeMap::new());

fn key(conn: &Connection, job: &Job) -> Key {
    (conn.path().unwrap_or_default().to_owned(), job.id.0)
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
    let minute = memory_minute(now);
    let keep = {
        let mut followed = FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner);
        let followed = followed.entry(key(conn, job)).or_default();
        followed.reads.add(took);
        match (in_use, followed.kept) {
            (Some(bytes), Some((kept_minute, most))) if kept_minute == minute && bytes <= most => {
                None
            }
            (Some(bytes), _) => {
                followed.kept = Some((minute, bytes));
                Some(bytes)
            }
            (None, _) => None,
        }
    };
    if let Some(bytes) = keep {
        conn.execute(
            "INSERT INTO job_memory (job, minute, most) VALUES (?1, ?2, ?3)
             ON CONFLICT (job, minute) DO UPDATE SET most = max(most, excluded.most)",
            params![job.id.0, minute, i64::try_from(bytes).unwrap_or(i64::MAX)],
        )?;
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

pub(crate) fn finished(conn: &Connection, job: &Job) {
    let followed = FOLLOWED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&key(conn, job));
    if let Some(followed) = followed {
        tracing::info!(
            name: "job.followed",
            id = job.id.0,
            name = job.name.as_str(),
            state = job.state.to_string(),
            reads = followed.reads.count,
            slowest_ms = followed.reads.slowest_ms(),
            "job.followed"
        );
    }
}
