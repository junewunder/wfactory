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
    pub may_miss_some: bool,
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
    pub may_miss_some: bool,
    pub at: Timestamp,
}

pub(crate) fn content_from(deleted: bool, blob: Option<String>) -> Content {
    match blob {
        _ if deleted => Content::Deleted,
        Some(blob) => Content::Blob(blob),
        None => Content::NotHashed,
    }
}

pub(crate) fn deleted_and_blob(content: &Content) -> (bool, Option<&str>) {
    match content {
        Content::Deleted => (true, None),
        Content::Blob(blob) => (false, Some(blob)),
        Content::NotHashed => (false, None),
    }
}

pub fn first_look(
    conn: &Connection,
    app: &str,
    session: &str,
    work_tree: &str,
) -> Result<Option<FirstLook>, Error> {
    let row = conn
        .query_row(
            "SELECT first_look.id, first_look.head, first_look.looked_at, first_look.may_miss_some
             FROM first_look JOIN opened_session ON opened_session.id = first_look.opened_session
             WHERE opened_session.app = ?1 AND opened_session.session = ?2 AND first_look.work_tree = ?3",
            params![app, session, work_tree],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    row.map(|(id, head, looked_at, may_miss_some)| {
        Ok(FirstLook {
            id: FirstLookId(id),
            head,
            looked_at: Timestamp::from_millisecond(looked_at)
                .map_err(|_| Error::CorruptFirstLook { id, looked_at })?,
            may_miss_some,
        })
    })
    .transpose()
}

pub fn trees_looked_at(conn: &Connection, app: &str, session: &str) -> Result<Vec<String>, Error> {
    let mut trees = conn.prepare_cached(
        "SELECT first_look.work_tree
         FROM first_look JOIN opened_session ON opened_session.id = first_look.opened_session
         WHERE opened_session.app = ?1 AND opened_session.session = ?2
         ORDER BY first_look.id",
    )?;
    let trees = trees.query_map(params![app, session], |row| row.get(0))?;
    Ok(trees.collect::<Result<_, _>>()?)
}

pub fn found_changed(conn: &Connection, look: FirstLookId) -> Result<Vec<FoundChanged>, Error> {
    let mut found = conn.prepare_cached(
        "SELECT path, staged, untracked, deleted, blob FROM found_changed WHERE first_look = ?1",
    )?;
    let found = found.query_map([look.0], |row| {
        let deleted: bool = row.get(3)?;
        let blob: Option<String> = row.get(4)?;
        Ok(FoundChanged {
            path: row.get(0)?,
            staged: row.get(1)?,
            untracked: row.get(2)?,
            content: content_from(deleted, blob),
        })
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

pub fn found_any_changed(conn: &Connection, app: &str, session: &str) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM found_changed
                        JOIN first_look ON first_look.id = found_changed.first_look
                        JOIN opened_session ON opened_session.id = first_look.opened_session
                        WHERE opened_session.app = ?1 AND opened_session.session = ?2)",
        params![app, session],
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
                "INSERT INTO first_look (opened_session, work_tree, head, looked_at, may_miss_some)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (opened_session, work_tree) DO NOTHING
                 RETURNING id",
                params![
                    session.0,
                    looked.work_tree,
                    looked.head,
                    looked.at.as_millisecond(),
                    looked.may_miss_some
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = kept else {
            return Ok(false);
        };
        {
            let mut insert = change.sql().prepare_cached(
                "INSERT INTO found_changed (first_look, path, staged, untracked, deleted, blob)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for found in &looked.found {
                let (deleted, blob) = deleted_and_blob(&found.content);
                insert.execute(params![
                    id,
                    found.path,
                    found.staged,
                    found.untracked,
                    deleted,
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
            may_miss_some = looked.may_miss_some,
            "first_look.kept"
        );
        Ok(true)
    }
}
