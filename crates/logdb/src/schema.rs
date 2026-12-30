use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior};

use crate::{Error, OPEN_RETRIED_FOR};

const OPEN_RETRY: Duration = Duration::from_millis(20);

pub const VERSION: i64 = 1;

const VERSION_1: &str = "
CREATE TABLE span (
  id INTEGER PRIMARY KEY,
  parent INTEGER REFERENCES span(id),
  invocation TEXT NOT NULL,
  name TEXT NOT NULL,
  target TEXT NOT NULL,
  fields TEXT NOT NULL,
  opened_at INTEGER NOT NULL,
  closed_at INTEGER,
  busy_ns INTEGER,
  idle_ns INTEGER
) STRICT;
CREATE TABLE event (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  level TEXT NOT NULL,
  target TEXT NOT NULL,
  name TEXT NOT NULL,
  span INTEGER REFERENCES span(id),
  invocation TEXT NOT NULL,
  fields TEXT NOT NULL
) STRICT;
CREATE INDEX event_name ON event(name, at);
CREATE INDEX event_at ON event(at);
CREATE INDEX span_invocation ON span(invocation);
CREATE VIEW transition AS
  SELECT id, at, invocation,
         json_extract(fields, '$.machine') AS machine,
         json_extract(fields, '$.id') AS subject,
         json_extract(fields, '$.from') AS from_state,
         json_extract(fields, '$.event') AS event,
         json_extract(fields, '$.to') AS to_state,
         json_extract(fields, '$.actor') AS actor,
         json_extract(fields, '$.note') AS note,
         json_extract(fields, '$.detail') AS detail,
         json_extract(json_extract(fields, '$.detail'), '$.attempt') AS attempt
  FROM event WHERE name = 'transition';
CREATE VIEW command AS
  SELECT s.id, s.invocation, json_extract(s.fields, '$.command') AS command,
         s.opened_at, s.closed_at, s.busy_ns,
         json_extract(e.fields, '$.ok') AS ok, json_extract(e.fields, '$.error') AS error
  FROM span s LEFT JOIN event e ON e.invocation = s.invocation AND e.name = 'cmd.end'
  WHERE s.name = 'cmd';
PRAGMA user_version = 1;
";

pub fn open(path: &Path) -> Result<Connection, Error> {
    let tries = OPEN_RETRIED_FOR.as_millis() / OPEN_RETRY.as_millis();
    let mut tried = 0;
    loop {
        match open_once(path) {
            Err(Error::Sqlite(error))
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) && tried < tries =>
            {
                tried += 1;
                std::thread::sleep(OPEN_RETRY);
            }
            opened => return opened,
        }
    }
}

pub fn writer(path: &Path, flags: OpenFlags) -> Result<Connection, Error> {
    let mut conn = Connection::open_with_flags(path, flags)?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    Ok(conn)
}

fn open_once(path: &Path) -> Result<Connection, Error> {
    let mut conn = writer(path, OpenFlags::default())?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found == 0 {
        tx.execute_batch(VERSION_1)?;
    } else {
        refuse_unless_understood(found)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn refuse_a_log_of_another_version(log: &Connection) -> Result<(), Error> {
    refuse_unless_understood(log.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn refuse_unless_understood(found: i64) -> Result<(), Error> {
    match found {
        VERSION => Ok(()),
        found if found > VERSION => Err(Error::SchemaTooNew {
            found,
            supported: VERSION,
        }),
        found => Err(Error::SchemaUnknown { found }),
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::OpenFlags;

    #[test]
    fn the_log_leaves_fullfsync_off_for_writes_and_checkpoints_on_every_system()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("log.db");
        for conn in [
            super::open(&path)?,
            super::writer(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?,
        ] {
            let enabled: bool = conn.pragma_query_value(None, "fullfsync", |row| row.get(0))?;
            assert!(
                !enabled,
                "enable fullfsync only for the store, leave it off for the log"
            );
        }
        Ok(())
    }
}
