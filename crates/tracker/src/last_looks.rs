use jiff::Timestamp;
use jobs::JobId;
use rusqlite::{Connection, OptionalExtension, Row, params};
use store::Store;

use crate::first_looks::{content_from, deleted_and_blob};
use crate::{Error, FoundChanged, OpenedSessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastLookId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastLook {
    pub id: LastLookId,
    pub session: OpenedSessionId,
    pub head: Option<String>,
    pub looked_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftBy {
    ThatSession,
    SomeoneBefore,
    NotKnown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftChanged {
    pub file: FoundChanged,
    pub by: LeftBy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub work_tree: String,
    pub head: Option<String>,
    pub changed: Vec<LeftChanged>,
    pub jobs: Vec<JobId>,
    pub at: Timestamp,
}

impl LeftBy {
    fn as_kept(self) -> Option<bool> {
        match self {
            LeftBy::ThatSession => Some(true),
            LeftBy::SomeoneBefore => Some(false),
            LeftBy::NotKnown => None,
        }
    }

    fn from_kept(its: Option<bool>) -> LeftBy {
        match its {
            Some(true) => LeftBy::ThatSession,
            Some(false) => LeftBy::SomeoneBefore,
            None => LeftBy::NotKnown,
        }
    }
}

pub fn last_look(conn: &Connection, work_tree: &str) -> Result<Option<LastLook>, Error> {
    let row: Option<(i64, i64, Option<String>, i64)> = conn
        .query_row(
            "SELECT id, opened_session, head, looked_at FROM last_look WHERE work_tree = ?1",
            [work_tree],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    row.map(|(id, session, head, looked_at)| {
        Ok(LastLook {
            id: LastLookId(id),
            session: OpenedSessionId(session),
            head,
            looked_at: Timestamp::from_millisecond(looked_at)
                .map_err(|_| Error::CorruptLastLook { id, looked_at })?,
        })
    })
    .transpose()
}

pub fn left_changed(conn: &Connection, look: LastLookId) -> Result<Vec<LeftChanged>, Error> {
    let read = |row: &Row<'_>| {
        Ok(LeftChanged {
            file: FoundChanged {
                path: row.get(0)?,
                staged: row.get(1)?,
                untracked: row.get(2)?,
                content: content_from(row.get(3)?, row.get(4)?),
            },
            by: LeftBy::from_kept(row.get(5)?),
        })
    };
    let mut left = conn.prepare_cached(
        "SELECT path, staged, untracked, deleted, blob, its FROM left_changed WHERE last_look = ?1 ORDER BY path",
    )?;
    let left = left.query_map([look.0], read)?;
    Ok(left.collect::<Result<_, _>>()?)
}

pub fn left_jobs(conn: &Connection, look: LastLookId) -> Result<Vec<JobId>, Error> {
    let mut left =
        conn.prepare_cached("SELECT job FROM left_job WHERE last_look = ?1 ORDER BY job")?;
    let left = left.query_map([look.0], |row| row.get(0).map(JobId))?;
    Ok(left.collect::<Result<_, _>>()?)
}

pub struct LastLooks<'store> {
    store: &'store mut Store,
}

impl<'store> LastLooks<'store> {
    pub fn new(store: &'store mut Store) -> LastLooks<'store> {
        LastLooks { store }
    }

    pub fn keep(&mut self, session: OpenedSessionId, left: &Left) -> Result<bool, Error> {
        let change = self.store.change()?;
        let kept: Option<i64> = change
            .sql()
            .query_row(
                "INSERT INTO last_look (work_tree, opened_session, head, looked_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (work_tree) DO UPDATE
                 SET opened_session = excluded.opened_session, head = excluded.head, looked_at = excluded.looked_at
                 WHERE excluded.looked_at >= last_look.looked_at
                 RETURNING id",
                params![
                    left.work_tree,
                    session.0,
                    left.head,
                    left.at.as_millisecond()
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = kept else {
            return Ok(false);
        };
        for emptied in [
            "DELETE FROM left_changed WHERE last_look = ?1",
            "DELETE FROM left_job WHERE last_look = ?1",
        ] {
            change.sql().execute(emptied, [id])?;
        }
        {
            let mut insert = change.sql().prepare_cached(
                "INSERT INTO left_changed (last_look, path, staged, untracked, deleted, blob, its)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for LeftChanged { file, by } in &left.changed {
                let (deleted, blob) = deleted_and_blob(&file.content);
                insert.execute(params![
                    id,
                    file.path,
                    file.staged,
                    file.untracked,
                    deleted,
                    blob,
                    by.as_kept()
                ])?;
            }
            let mut insert = change
                .sql()
                .prepare_cached("INSERT INTO left_job (last_look, job) VALUES (?1, ?2)")?;
            for job in &left.jobs {
                insert.execute([id, job.0])?;
            }
        }
        change.commit()?;
        tracing::info!(
            name: "last_look.kept",
            id,
            opened_session = session.0,
            work_tree = left.work_tree,
            uncommitted = left.changed.len(),
            jobs = left.jobs.len(),
            "last_look.kept"
        );
        Ok(true)
    }
}
