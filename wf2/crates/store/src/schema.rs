use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::{BUSY_TIMEOUT, Error};

const OPEN_RETRY: Duration = Duration::from_millis(20);

pub const VERSION: i64 = 3;

pub const STORE_ID_KEY: &str = "store_id";

const VERSION_1: &str = "
CREATE TABLE meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;
CREATE TABLE task (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL CHECK (length(title) > 0),
  body TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL DEFAULT 'task' CHECK (length(kind) > 0),
  state TEXT NOT NULL,
  attempt INTEGER NOT NULL DEFAULT 0,
  holder TEXT,
  lease_until INTEGER,
  created_at INTEGER NOT NULL,
  CHECK ((state = 'claimed') = (holder IS NOT NULL)),
  CHECK ((state = 'claimed') = (lease_until IS NOT NULL))
) STRICT;
CREATE TABLE transition (
  id INTEGER PRIMARY KEY,
  machine TEXT NOT NULL,
  subject INTEGER NOT NULL,
  at INTEGER NOT NULL,
  from_state TEXT NOT NULL,
  event TEXT NOT NULL,
  to_state TEXT NOT NULL,
  actor TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  detail TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE INDEX transition_subject ON transition(machine, subject, id);
CREATE TABLE job (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  tag TEXT UNIQUE,
  state TEXT NOT NULL,
  spec TEXT NOT NULL,
  launched_at INTEGER NOT NULL,
  ended_at INTEGER,
  ending TEXT
) STRICT;
CREATE TABLE effect (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  attempt INTEGER NOT NULL,
  seq INTEGER NOT NULL,
  kind TEXT NOT NULL,
  input TEXT NOT NULL,
  result TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  UNIQUE (task, attempt, seq)
) STRICT;
CREATE TABLE submission (
  effect INTEGER PRIMARY KEY REFERENCES effect(id),
  outcome TEXT NOT NULL,
  report TEXT NOT NULL,
  at INTEGER NOT NULL
) STRICT;
PRAGMA user_version = 1;
";

const VERSION_2: &str = "
CREATE TABLE candidate (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  attempt INTEGER NOT NULL,
  commit_sha TEXT NOT NULL,
  base TEXT NOT NULL,
  handed_at INTEGER NOT NULL,
  checked TEXT NOT NULL,
  checks TEXT NOT NULL,
  refusal TEXT,
  landed TEXT,
  put_backs INTEGER NOT NULL DEFAULT 0,
  steps_from INTEGER,
  UNIQUE (task, attempt),
  CHECK (refusal IS NULL OR landed IS NULL)
) STRICT;
ALTER TABLE task ADD COLUMN refusals INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task ADD COLUMN candidate INTEGER REFERENCES candidate(id)
  CHECK ((state IN ('ready_to_land', 'landing', 'recalling')) = (candidate IS NOT NULL));
PRAGMA user_version = 2;
";

const VERSION_3: &str = "
CREATE TRIGGER effect_starts_in_flight BEFORE INSERT ON effect
WHEN NEW.result IS NOT NULL OR NEW.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a step row is written in flight, before its work starts: insert it with no result and no ended_at, and write both when it ends');
END;
CREATE TRIGGER effect_ends_once BEFORE UPDATE OF result, ended_at ON effect
WHEN OLD.result IS NOT NULL OR OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a finished step keeps its result: a replay returns the recorded result instead of ending the step again');
END;
CREATE TRIGGER effect_ends_with_its_result BEFORE UPDATE OF result, ended_at ON effect
WHEN (NEW.result IS NULL) != (NEW.ended_at IS NULL)
BEGIN
  SELECT RAISE(ABORT, 'a step ends with its result: write result and ended_at in one update');
END;
PRAGMA user_version = 3;
";

pub fn open(path: &Path, id_if_new: Uuid) -> Result<(Connection, Uuid), Error> {
    let tries = BUSY_TIMEOUT.as_millis() / OPEN_RETRY.as_millis();
    let mut tried = 0;
    loop {
        match open_once(path, id_if_new) {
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

fn open_once(path: &Path, id_if_new: Uuid) -> Result<(Connection, Uuid), Error> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let id = migrate(&mut conn, id_if_new)?;
    Ok((conn, id))
}

fn migrate(conn: &mut Connection, id_if_new: Uuid) -> Result<Uuid, Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match found {
        0 => {
            tx.execute_batch(VERSION_1)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![STORE_ID_KEY, id_if_new.to_string()],
            )?;
            tx.execute_batch(VERSION_2)?;
            tx.execute_batch(VERSION_3)?;
        }
        1 => {
            tx.execute_batch(VERSION_2)?;
            tx.execute_batch(VERSION_3)?;
        }
        2 => tx.execute_batch(VERSION_3)?,
        VERSION => {}
        found if found > VERSION => {
            return Err(Error::SchemaTooNew {
                found,
                supported: VERSION,
            });
        }
        found => return Err(Error::SchemaUnknown { found }),
    }
    let stored: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![STORE_ID_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let id = match stored {
        None => return Err(Error::NoStoreId),
        Some(text) => Uuid::parse_str(&text).map_err(|_| Error::Corrupt {
            table: "meta",
            id: 0,
            column: "value",
            value: text,
        })?,
    };
    tx.commit()?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, params};
    use uuid::Uuid;

    use super::{STORE_ID_KEY, VERSION, VERSION_1, VERSION_2, open};

    #[test]
    fn a_file_at_version_1_gains_the_candidate_table_and_keeps_its_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(VERSION_1).unwrap();
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, attempt, holder, lease_until, created_at) VALUES ('held', 'claimed', 2, 'lane', 9, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, id) = open(&path, Uuid::from_u128(8)).unwrap();
        assert_eq!(id, Uuid::from_u128(7));
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: (String, i64, i64, Option<i64>) = conn
            .query_row(
                "SELECT state, attempt, refusals, candidate FROM task WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (String::from("claimed"), 2, 0, None));
        let candidates: i64 = conn
            .query_row("SELECT count(*) FROM candidate", [], |row| row.get(0))
            .unwrap();
        assert_eq!(candidates, 0);
    }

    #[test]
    fn a_file_at_version_2_gains_the_rule_that_a_step_ends_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(VERSION_1).unwrap();
        old.execute_batch(VERSION_2).unwrap();
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('t', 'queued', 0)",
            [],
        )
        .unwrap();
        old.execute(
            "INSERT INTO effect (task, attempt, seq, kind, input, result, started_at, ended_at) VALUES (1, 1, 0, 'x', '{}', '1', 0, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        assert!(
            conn.execute("UPDATE effect SET result = '2', ended_at = 1", [])
                .is_err()
        );
    }
}
