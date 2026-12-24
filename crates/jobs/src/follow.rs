use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use os::{HeldPeak, InUse, Observed, Os, Unreachable};
use rusqlite::{Connection, OptionalExtension, params};

use machines::Machine;
use machines::job::State;

use crate::{Error, Job, JobId, READINGS_APART, decide};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Most {
    with_files: u64,
    held: Option<u64>,
}

impl Most {
    fn and(self, in_use: InUse) -> Most {
        Most {
            with_files: self.with_files.max(in_use.with_files),
            held: self.held.max(in_use.held),
        }
    }

    fn rose_from(self, written: Most) -> bool {
        let rose = |most: u64, written: u64| most > written + written / MEMORY_RISE_WRITTEN;
        rose(self.with_files, written.with_files)
            || self
                .held
                .is_some_and(|held| written.held.is_none_or(|written| rose(held, written)))
    }
}

#[derive(Debug, Clone, Copy)]
struct Minute {
    minute: i64,
    most: Most,
    written: Most,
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
            memory_in_use: Some(in_use),
            ..
        } => Some(*in_use),
        _ => None,
    };
    let mut writes: Vec<(i64, Most)> = Vec::new();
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
        if let Some(in_use) = in_use {
            writes = kept_memory(&mut followed.memory, memory_minute(now), in_use);
        }
        lapsed
    };
    for id in lapsed {
        if let Err(error) = stop_if_ended(conn, JobId(id)) {
            unrecorded(JobId(id), &error);
        }
    }
    for (minute, most) in writes {
        keep_memory(conn, job.id, minute, most)?;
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

fn kept_memory(memory: &mut Option<Minute>, minute: i64, in_use: InUse) -> Vec<(i64, Most)> {
    let mut writes = Vec::new();
    match memory {
        Some(kept) if kept.minute == minute => {
            kept.most = kept.most.and(in_use);
            if kept.most.rose_from(kept.written) {
                kept.written = kept.most;
                writes.push((minute, kept.most));
            }
        }
        _ => {
            if let Some(kept) = memory.filter(|kept| kept.most != kept.written) {
                writes.push((kept.minute, kept.most));
            }
            let most = Most {
                with_files: in_use.with_files,
                held: in_use.held,
            };
            *memory = Some(Minute {
                minute,
                most,
                written: most,
            });
            writes.push((minute, most));
        }
    }
    writes
}

fn keep_memory(conn: &Connection, job: JobId, minute: i64, most: Most) -> Result<(), Error> {
    let stored = |bytes: u64| i64::try_from(bytes).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO job_memory (job, minute, most, held) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (job, minute) DO UPDATE SET
           most = max(most, excluded.most),
           held = coalesce(max(held, excluded.held), held, excluded.held)",
        params![
            job.0,
            minute,
            stored(most.with_files),
            most.held.map(stored)
        ],
    )?;
    Ok(())
}

pub(crate) fn keep_held_peak(
    os: &dyn Os,
    job: &Job,
    observed: &Observed,
    now: Timestamp,
) -> Result<(), Unreachable> {
    let held = match observed {
        Observed::NotStarted => 0,
        Observed::Starting if job.state == State::Launching => 0,
        Observed::Running {
            memory_in_use: Some(InUse {
                held: Some(held), ..
            }),
            ..
        } => *held,
        _ => return Ok(()),
    };
    let before = os.held_peak(&job.name);
    let last_read = before.map_or(job.launched_at, |peak| peak.read_at);
    let gap_now = now.duration_since(last_read) > READINGS_APART;
    let peak = HeldPeak {
        bytes: before.map_or(held, |peak| peak.bytes.max(held)),
        read_at: last_read.max(now),
        had_gap: gap_now || before.is_some_and(|peak| peak.had_gap),
    };
    os.keep_held_peak(&job.name, Some(peak))
}

pub(crate) fn held_peak_of_the_whole_run(
    os: &dyn Os,
    job: &Job,
    ended_at: Timestamp,
) -> Option<u64> {
    os.held_peak(&job.name)
        .filter(|peak| {
            peak.bytes > 0
                && !peak.had_gap
                && ended_at.duration_since(peak.read_at) <= READINGS_APART
        })
        .map(|peak| peak.bytes)
}

pub(crate) fn unrecorded(job: JobId, error: &dyn std::fmt::Display) {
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
    if let Some(kept) = followed.memory.filter(|kept| kept.most != kept.written) {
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
