use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::{Error, OpenedSessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstLookId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstLook {
    pub id: FirstLookId,
    pub head: Option<String>,
    pub looked_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Deleted,
    Blob(String),
    NotHashed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundChanged {
    pub path: Vec<u8>,
    pub staged: bool,
    pub untracked: bool,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Looked {
    pub work_tree: String,
    pub head: Option<String>,
    pub found: Vec<FoundChanged>,
    pub at: Timestamp,
}

pub fn first_look(
    conn: &Connection,
    app: &str,
    session: &str,
    work_tree: &str,
) -> Result<Option<FirstLook>, Error> {
    let row = conn
        .query_row(
            "SELECT first_look.id, first_look.head, first_look.looked_at
             FROM first_look JOIN opened_session ON opened_session.id = first_look.opened_session
             WHERE opened_session.app = ?1 AND opened_session.session = ?2 AND first_look.work_tree = ?3",
            params![app, session, work_tree],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(id, head, looked_at)| {
        Ok(FirstLook {
            id: FirstLookId(id),
            head,
            looked_at: Timestamp::from_millisecond(looked_at)
                .map_err(|_| Error::CorruptFirstLook { id, looked_at })?,
        })
    })
    .transpose()
}

pub fn found_changed(
    conn: &Connection,
    look: FirstLookId,
    path: &[u8],
) -> Result<Option<FoundChanged>, Error> {
    Ok(conn
        .query_row(
            "SELECT path, staged, untracked, deleted, blob FROM found_changed
             WHERE first_look = ?1 AND path = ?2",
            params![look.0, path],
            |row| {
                let deleted: bool = row.get(3)?;
                let blob: Option<String> = row.get(4)?;
                Ok(FoundChanged {
                    path: row.get(0)?,
                    staged: row.get(1)?,
                    untracked: row.get(2)?,
                    content: match blob {
                        _ if deleted => Content::Deleted,
                        Some(blob) => Content::Blob(blob),
                        None => Content::NotHashed,
                    },
                })
            },
        )
        .optional()?)
}

pub fn any_found_below(conn: &Connection, look: FirstLookId, folder: &[u8]) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM found_changed
                        WHERE first_look = ?1 AND substr(path, 1, length(?2)) = ?2)",
        params![look.0, folder],
        |row| row.get(0),
    )?)
}

pub fn not_seen_committed(conn: &Connection, look: FirstLookId) -> Result<Vec<Vec<u8>>, Error> {
    let mut asked = conn.prepare(
        "SELECT path FROM found_changed
         WHERE first_look = ?1 AND NOT EXISTS (
           SELECT 1 FROM found_committed
           WHERE found_committed.first_look = found_changed.first_look
             AND found_committed.path = found_changed.path)",
    )?;
    let paths = asked.query_map([look.0], |row| row.get(0))?;
    Ok(paths.collect::<Result<_, _>>()?)
}

pub fn seen_committed(conn: &Connection, look: FirstLookId, path: &[u8]) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM found_committed WHERE first_look = ?1 AND path = ?2)",
        params![look.0, path],
        |row| row.get(0),
    )?)
}

pub struct FirstLooks<'store> {
    store: &'store mut Store,
}

impl<'store> FirstLooks<'store> {
    pub fn new(store: &'store mut Store) -> FirstLooks<'store> {
        FirstLooks { store }
    }

    pub fn keep_the_first(
        &mut self,
        session: OpenedSessionId,
        looked: &Looked,
    ) -> Result<bool, Error> {
        let change = self.store.change()?;
        let kept: Option<i64> = change
            .sql()
            .query_row(
                "INSERT INTO first_look (opened_session, work_tree, head, looked_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (opened_session, work_tree) DO NOTHING
                 RETURNING id",
                params![
                    session.0,
                    looked.work_tree,
                    looked.head,
                    looked.at.as_millisecond()
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = kept else {
            return Ok(false);
        };
        {
            let mut insert = change.sql().prepare(
                "INSERT INTO found_changed (first_look, path, staged, untracked, deleted, blob)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for found in &looked.found {
                let blob = match &found.content {
                    Content::Blob(blob) => Some(blob),
                    Content::Deleted | Content::NotHashed => None,
                };
                insert.execute(params![
                    id,
                    found.path,
                    found.staged,
                    found.untracked,
                    found.content == Content::Deleted,
                    blob
                ])?;
            }
        }
        change.commit()?;
        tracing::info!(
            name: "first_look.kept",
            id,
            opened_session = session.0,
            work_tree = looked.work_tree,
            found = looked.found.len(),
            "first_look.kept"
        );
        Ok(true)
    }

    pub fn keep_seen_committed(
        &mut self,
        look: FirstLookId,
        paths: &[Vec<u8>],
        head: &str,
        at: Timestamp,
    ) -> Result<(), Error> {
        if paths.is_empty() {
            return Ok(());
        }
        let change = self.store.change()?;
        {
            let mut insert = change.sql().prepare(
                "INSERT INTO found_committed (first_look, path, head, seen_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (first_look, path) DO NOTHING",
            )?;
            for path in paths {
                insert.execute(params![look.0, path, head, at.as_millisecond()])?;
            }
        }
        change.commit()?;
        tracing::info!(
            name: "first_look.seen_committed",
            id = look.0,
            head,
            seen = paths.len(),
            "first_look.seen_committed"
        );
        Ok(())
    }
}
