use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

use crate::schema::OpenRun;
use crate::{
    Error, OpenedBy, Store, WhenMoved, WhenRefused, open_read_only, opened_by_over, restored,
    schema, state_dir_of, version_of,
};

const COPY: &str = "copy.db";
const LOG_OF_CHANGES: &str = "-wal";
const SHARED_INDEX: &str = "-shm";

pub struct Untouched {
    pub store: Store,
    pub schema: i64,
    pub opened_by: OpenedBy,
}

impl Untouched {
    fn copied_to(copy: &Path, schema: i64, opened_by: OpenedBy) -> Result<Untouched, Error> {
        Ok(Untouched {
            store: Store::open_with(copy, Uuid::nil(), OpenRun::IsMoved)?,
            schema,
            opened_by,
        })
    }

    pub fn damage(&self) -> Result<Option<String>, Error> {
        damage_in(&self.store.conn)
    }
}

fn damage_in(conn: &Connection) -> Result<Option<String>, Error> {
    let said: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    Ok((said != "ok").then_some(said))
}

enum Reached {
    Live(Connection),
    Copied(Connection),
}

fn reach(live: &Path, copy: &Path) -> Result<Reached, Error> {
    let has_changes = beside(live, LOG_OF_CHANGES)
        .metadata()
        .is_ok_and(|log| log.len() > 0);
    let is_shared = beside(live, SHARED_INDEX).exists();
    if has_changes && !is_shared {
        for part in ["", LOG_OF_CHANGES] {
            let from = beside(live, part);
            std::fs::copy(&from, beside(copy, part)).map_err(|source| Error::Io {
                what: "copy",
                path: from,
                source,
            })?;
        }
        return Ok(Reached::Copied(open_read_only(copy)?));
    }
    let how = if has_changes {
        "readonly_shm=1"
    } else {
        "immutable=1"
    };
    Ok(Reached::Live(open_touching_nothing(live, how)?))
}

pub fn opened_by_untouched(live: &Path, scratch: &Path) -> Result<OpenedBy, Error> {
    let (Reached::Live(conn) | Reached::Copied(conn)) = reach(live, &scratch.join(COPY))?;
    match damage_in(&conn)? {
        Some(why) => Err(Error::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(why),
        ))),
        None => opened_by_over(&conn),
    }
}

impl Store {
    pub fn open_untouched(live: &Path, scratch: &Path) -> Result<Untouched, Error> {
        let copy = scratch.join(COPY);
        let conn = match reach(live, &copy)? {
            Reached::Live(conn) => conn,
            Reached::Copied(copied) => {
                let (schema, opened_by) = (version_of(&copied)?, opened_by_over(&copied)?);
                drop(copied);
                return Untouched::copied_to(&copy, schema, opened_by);
            }
        };
        let found = version_of(&conn)?;
        if found > schema::VERSION {
            return Err(schema::too_new(&conn, found, schema::VERSION));
        }
        if found < schema::VERSION {
            let opened_by = opened_by_over(&conn)?;
            conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
            return Untouched::copied_to(&copy, found, opened_by);
        }
        conn.execute_batch(schema::RUNNING_BUILD)?;
        let id = schema::stored_id(&conn)?;
        let store = Store {
            id,
            sessions_from: restored::sessions_from(&conn).unwrap_or(id),
            conn,
            state_dir: state_dir_of(live),
            migrated: false,
            schema: schema::VERSION,
            when_moved: WhenMoved::ReportAnError,
            when_refused: WhenRefused::Fail,
        };
        Ok(Untouched {
            store,
            schema: found,
            opened_by: OpenedBy::ThisBuild,
        })
    }
}

fn beside(database: &Path, what: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(what);
    PathBuf::from(name)
}

fn open_touching_nothing(live: &Path, how: &str) -> Result<Connection, Error> {
    let absolute = std::path::absolute(live).map_err(|source| Error::Io {
        what: "find",
        path: live.to_path_buf(),
        source,
    })?;
    let mut uri = b"file:".to_vec();
    for byte in absolute.as_os_str().as_bytes() {
        match byte {
            b'%' | b'?' | b'#' => uri.extend(format!("%{byte:02x}").bytes()),
            byte => uri.push(*byte),
        }
    }
    uri.extend(format!("?{how}").bytes());
    let mut conn = Connection::open_with_flags(
        PathBuf::from(OsString::from_vec(uri)),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    Ok(conn)
}
