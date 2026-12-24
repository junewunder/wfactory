use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::folder_wait::{Event, State};
use os::{FolderHolder, HeldFolder};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;
use store::{Change, Store};

use crate::{Error, JOBS_ACTOR, Job, JobId, by_name, load_job};

const COMMAND_SHOWN: usize = 80;
const NOT_NAMED: &str = "a process that was gone before wf could name it";
const JOB_ENDED: &str = "the job ended";
const COLUMNS: &str = "job, folder, held_by, holder, started_at";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderWait {
    pub job: JobId,
    pub folder: PathBuf,
    pub held_by: String,
    pub holder: Option<JobId>,
    pub since: Timestamp,
}

pub fn command_in_brief(command: &[String]) -> String {
    let whole = command.join(" ");
    let line = whole.lines().next().unwrap_or_default();
    if line.len() == whole.len() && line.chars().count() <= COMMAND_SHOWN {
        return whole;
    }
    let shown: String = line.chars().take(COMMAND_SHOWN).collect();
    format!("{shown}...")
}

struct Holder {
    in_words: String,
    job: Option<JobId>,
}

impl Holder {
    fn of(conn: &Connection, holder: &FolderHolder) -> Result<Holder, Error> {
        let Some(name) = &holder.job else {
            return Ok(Holder {
                in_words: format!("process {}, outside any job wf started", holder.pid),
                job: None,
            });
        };
        Ok(match by_name(conn, name)? {
            Some(job) => Holder {
                in_words: format!("job {} (`{}`)", job.id, command_in_brief(&job.spec.command)),
                job: Some(job.id),
            },
            None => Holder {
                in_words: format!("{name}, which this factory did not start"),
                job: None,
            },
        })
    }
}

fn read(conn: &Connection, only: &str, job: Option<JobId>) -> Result<Vec<FolderWait>, Error> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM job_folder_wait WHERE ended_at IS NULL {only} ORDER BY started_at, job"
    ))?;
    let rows: Vec<(i64, String, String, Option<i64>, i64)> = statement
        .query_map(rusqlite::params_from_iter(job.map(|job| job.0)), |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(job, folder, held_by, holder, since)| {
            Ok(FolderWait {
                job: JobId(job),
                folder: PathBuf::from(folder),
                held_by,
                holder: holder.map(JobId),
                since: Timestamp::from_millisecond(since).map_err(|_| Error::Corrupt {
                    id: JobId(job),
                    column: "job_folder_wait.started_at",
                    value: since.to_string(),
                })?,
            })
        })
        .collect()
}

pub(crate) fn open(conn: &Connection) -> Result<Vec<FolderWait>, Error> {
    read(conn, "", None)
}

pub(crate) fn open_of(conn: &Connection, job: JobId) -> Result<Option<FolderWait>, Error> {
    Ok(read(conn, "AND job = ?1", Some(job))?.pop())
}

pub(crate) fn waited(
    conn: &Connection,
    job: JobId,
    now: Timestamp,
) -> Result<SignedDuration, Error> {
    let waited: Option<i64> = conn
        .query_row(
            "SELECT sum(max(coalesce(ended_at, ?2) - started_at, 0)) FROM job_folder_wait WHERE job = ?1",
            params![job.0, now.as_millisecond()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(SignedDuration::from_millis(waited.unwrap_or(0)))
}

fn holder_seen(conn: &Connection, seen: &HeldFolder) -> Result<Option<Holder>, Error> {
    seen.holder
        .as_ref()
        .map(|holder| Holder::of(conn, holder))
        .transpose()
}

fn is_as_kept(conn: &Connection, job: JobId, seen: Option<&HeldFolder>) -> Result<bool, Error> {
    Ok(match (open_of(conn, job)?, seen) {
        (None, None) => true,
        (Some(open), Some(seen)) => {
            open.folder == seen.folder
                && holder_seen(conn, seen)?.is_none_or(|holder| holder.in_words == open.held_by)
        }
        _ => false,
    })
}

pub(crate) fn hear(
    store: &mut Store,
    job: JobId,
    seen: Option<&HeldFolder>,
    now: Timestamp,
) -> Result<(), Error> {
    if is_as_kept(store.sql()?, job, seen)? {
        return Ok(());
    }
    let mut change = store.change()?;
    if load_job(change.sql(), job)?.state.is_final() || is_as_kept(change.sql(), job, seen)? {
        return Ok(());
    }
    let mut open = open_of(change.sql(), job)?;
    if open
        .as_ref()
        .is_some_and(|open| seen.is_none_or(|seen| seen.folder != open.folder))
    {
        end(&mut change, job, "it got the folder", now)?;
        open = None;
    }
    if let Some(seen) = seen {
        let holder = holder_seen(change.sql(), seen)?.unwrap_or(Holder {
            in_words: String::from(NOT_NAMED),
            job: None,
        });
        match open {
            None => begin(&mut change, job, seen, &holder, now)?,
            Some(open) => hand_over(&mut change, &open, &holder, now)?,
        }
    }
    change.commit()?;
    Ok(())
}

fn begin(
    change: &mut Change<'_>,
    job: JobId,
    seen: &HeldFolder,
    holder: &Holder,
    now: Timestamp,
) -> Result<(), Error> {
    let folder = seen.folder.to_string_lossy();
    change.transition(
        job.0,
        State::INITIAL,
        Event::Block,
        JOBS_ACTOR,
        &holder.in_words,
        json!({ "folder": folder, "holder": holder.job }),
        now,
    )?;
    change.sql().execute(
        "INSERT INTO job_folder_wait (job, folder, held_by, holder, started_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            job.0,
            folder,
            holder.in_words,
            holder.job.map(|job| job.0),
            now.as_millisecond()
        ],
    )?;
    Ok(())
}

fn hand_over(
    change: &mut Change<'_>,
    open: &FolderWait,
    holder: &Holder,
    now: Timestamp,
) -> Result<(), Error> {
    change.transition(
        open.job.0,
        State::Waiting,
        Event::HandOver,
        JOBS_ACTOR,
        &holder.in_words,
        json!({ "folder": open.folder.to_string_lossy(), "holder": holder.job }),
        now,
    )?;
    change.sql().execute(
        "UPDATE job_folder_wait SET held_by = ?2, holder = ?3 WHERE job = ?1 AND ended_at IS NULL",
        params![open.job.0, holder.in_words, holder.job.map(|job| job.0)],
    )?;
    Ok(())
}

fn end(change: &mut Change<'_>, job: JobId, why: &str, now: Timestamp) -> Result<(), Error> {
    change.transition(
        job.0,
        State::Waiting,
        Event::Unblock,
        JOBS_ACTOR,
        why,
        json!({}),
        now,
    )?;
    change.sql().execute(
        "UPDATE job_folder_wait SET ended_at = max(?2, started_at) WHERE job = ?1 AND ended_at IS NULL",
        params![job.0, now.as_millisecond()],
    )?;
    Ok(())
}

pub(crate) fn end_with(
    change: &mut Change<'_>,
    job: &Job,
    ended_at: Timestamp,
) -> Result<(), Error> {
    if open_of(change.sql(), job.id)?.is_some() {
        end(change, job.id, JOB_ENDED, ended_at)?;
    }
    Ok(())
}
