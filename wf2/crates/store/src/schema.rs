use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::{BUSY_TIMEOUT, Error};

const OPEN_RETRY: Duration = Duration::from_millis(20);

pub const VERSION: i64 = 7;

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

const VERSION_4: &str = "
CREATE TABLE gate (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*'),
  title TEXT NOT NULL CHECK (length(title) > 0),
  created_at INTEGER NOT NULL,
  passed_at INTEGER,
  passed_note TEXT CHECK (passed_note IS NULL OR length(passed_note) > 0),
  CHECK ((passed_at IS NULL) = (passed_note IS NULL))
) STRICT;
CREATE TRIGGER gate_starts_closed BEFORE INSERT ON gate
WHEN NEW.passed_at IS NOT NULL OR NEW.passed_note IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a gate is added closed: insert it with no passed_at and no passed_note, and pass it later');
END;
CREATE TRIGGER gate_passes_once BEFORE UPDATE OF passed_at, passed_note ON gate
WHEN OLD.passed_at IS NOT NULL OR OLD.passed_note IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a passed gate stays passed with its note: a gate is passed once and never closed again');
END;
CREATE TRIGGER gate_keeps_its_name BEFORE UPDATE OF name ON gate
BEGIN
  SELECT RAISE(ABORT, 'a gate keeps its name: tasks name it in their needs');
END;
CREATE TABLE need (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  on_task INTEGER REFERENCES task(id),
  on_gate INTEGER REFERENCES gate(id),
  CHECK ((on_task IS NULL) != (on_gate IS NULL)),
  CHECK (on_task IS NULL OR on_task != task),
  UNIQUE (task, on_task),
  UNIQUE (task, on_gate)
) STRICT;
CREATE INDEX need_on_task ON need(on_task);
CREATE INDEX need_on_gate ON need(on_gate);
CREATE VIEW unmet_need AS
  SELECT need.id, need.task, need.on_task, need.on_gate FROM need
  LEFT JOIN task AS needed ON needed.id = need.on_task
  LEFT JOIN gate ON gate.id = need.on_gate
  WHERE (need.on_task IS NOT NULL AND needed.state != 'done')
     OR (need.on_gate IS NOT NULL AND gate.passed_at IS NULL);
PRAGMA user_version = 4;
";

const VERSION_5: &str = "
ALTER TABLE task ADD COLUMN starts_from TEXT
  CHECK (starts_from IS NULL OR (length(starts_from) IN (40, 64) AND starts_from NOT GLOB '*[^0-9a-f]*'));
CREATE TRIGGER task_keeps_where_it_starts BEFORE UPDATE OF starts_from ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the commit it starts from: add a new task to start from another');
END;
PRAGMA user_version = 5;
";

const VERSION_6: &str = "
ALTER TABLE task ADD COLUMN payload TEXT NOT NULL DEFAULT 'null' CHECK (json_valid(payload));
ALTER TABLE task ADD COLUMN key TEXT CHECK (key IS NULL OR length(key) > 0);
ALTER TABLE task ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
CREATE INDEX task_key ON task(key) WHERE key IS NOT NULL;
CREATE TRIGGER task_keeps_its_payload BEFORE UPDATE OF payload ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the payload it was added with: add a new task to carry another');
END;
CREATE TRIGGER task_keeps_its_key BEFORE UPDATE OF key ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the key it was added with: ensure a new task under another key');
END;
CREATE TABLE label (
  task INTEGER NOT NULL REFERENCES task(id),
  name TEXT NOT NULL CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*'),
  PRIMARY KEY (task, name)
) STRICT, WITHOUT ROWID;
CREATE INDEX label_name ON label(name, task);
PRAGMA user_version = 6;
";

const VERSION_7: &str = "
CREATE TABLE schedule (
  name TEXT PRIMARY KEY CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*'),
  run INTEGER NOT NULL CHECK (run > 0),
  holder TEXT NOT NULL CHECK (length(holder) > 0),
  started_at INTEGER NOT NULL,
  ended_run INTEGER CHECK (ended_run IS NULL OR (ended_run > 0 AND ended_run <= run)),
  ended_at INTEGER,
  error TEXT,
  CHECK ((ended_run IS NULL) = (ended_at IS NULL)),
  CHECK (error IS NULL OR ended_at IS NOT NULL)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER schedule_run_only_rises BEFORE UPDATE OF run ON schedule
WHEN NEW.run <= OLD.run
BEGIN
  SELECT RAISE(ABORT, 'a scheduled function is taken under a higher run number each time');
END;
PRAGMA user_version = 7;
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

const UPGRADES: [&str; 6] = [
    VERSION_2, VERSION_3, VERSION_4, VERSION_5, VERSION_6, VERSION_7,
];

fn upgrade_from(tx: &Connection, found: i64) -> Result<(), Error> {
    let skip = usize::try_from(found - 1).unwrap_or(0);
    for upgrade in UPGRADES.iter().skip(skip) {
        tx.execute_batch(upgrade)?;
    }
    Ok(())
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
            upgrade_from(&tx, 1)?;
        }
        found @ 1..VERSION => upgrade_from(&tx, found)?,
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

    use super::{
        STORE_ID_KEY, VERSION, VERSION_1, VERSION_2, VERSION_3, VERSION_4, VERSION_5, VERSION_6,
        open,
    };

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

    fn fresh() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let (conn, _) = open(&dir.path().join("state.db"), Uuid::from_u128(8)).unwrap();
        conn.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('a', 'queued', 0), ('b', 'queued', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gate (name, title, created_at) VALUES ('api-review', 'The API is reviewed', 0)",
            [],
        )
        .unwrap();
        (dir, conn)
    }

    fn refused(conn: &Connection, sql: &str) -> String {
        conn.execute(sql, [])
            .map(|changed| format!("changed {changed} rows"))
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_gate_is_passed_once_with_its_note_and_never_closed_again() {
        let (_dir, conn) = fresh();
        assert!(
            refused(&conn, "UPDATE gate SET passed_at = 5").contains("CHECK"),
            "a pass needs its note"
        );
        assert!(refused(
            &conn,
            "INSERT INTO gate (name, title, created_at, passed_at, passed_note) VALUES ('open', 'Open', 0, 1, 'why')"
        )
        .contains("a gate is added closed"));
        conn.execute(
            "UPDATE gate SET passed_at = 5, passed_note = 'reviewed by the owner'",
            [],
        )
        .unwrap();
        for sql in [
            "UPDATE gate SET passed_at = NULL, passed_note = NULL",
            "UPDATE gate SET passed_at = 6",
            "UPDATE gate SET passed_note = 'changed my mind'",
        ] {
            assert!(
                refused(&conn, sql).contains("a passed gate stays passed"),
                "{sql}"
            );
        }
        assert!(refused(&conn, "UPDATE gate SET name = 'other'").contains("keeps its name"));
        assert!(
            refused(
                &conn,
                "INSERT INTO gate (name, title, created_at) VALUES ('Has Caps', 'x', 0)"
            )
            .contains("CHECK")
        );
    }

    #[test]
    fn a_need_names_exactly_one_existing_task_or_gate_once_and_never_its_own_task() {
        let (_dir, conn) = fresh();
        conn.execute("INSERT INTO need (task, on_task) VALUES (2, 1)", [])
            .unwrap();
        conn.execute("INSERT INTO need (task, on_gate) VALUES (2, 1)", [])
            .unwrap();
        for sql in [
            "INSERT INTO need (task, on_task) VALUES (2, 1)",
            "INSERT INTO need (task, on_gate) VALUES (2, 1)",
            "INSERT INTO need (task) VALUES (2)",
            "INSERT INTO need (task, on_task, on_gate) VALUES (1, 2, 1)",
            "INSERT INTO need (task, on_task) VALUES (1, 1)",
            "INSERT INTO need (task, on_task) VALUES (1, 9)",
            "INSERT INTO need (task, on_gate) VALUES (1, 9)",
        ] {
            refused(&conn, sql);
        }
        let unmet: i64 = conn
            .query_row(
                "SELECT count(*) FROM unmet_need WHERE task = 2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unmet, 2);
        conn.execute("UPDATE task SET state = 'done' WHERE id = 1", [])
            .unwrap();
        conn.execute("UPDATE gate SET passed_at = 1, passed_note = 'ok'", [])
            .unwrap();
        let unmet: i64 = conn
            .query_row("SELECT count(*) FROM unmet_need", [], |row| row.get(0))
            .unwrap();
        assert_eq!(unmet, 0);
    }

    #[test]
    fn a_file_at_version_3_gains_needs_and_gates_and_keeps_its_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(VERSION_1).unwrap();
        old.execute_batch(VERSION_2).unwrap();
        old.execute_batch(VERSION_3).unwrap();
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: String = conn
            .query_row("SELECT title FROM task", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, "kept");
        let (needs, gates): (i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM need), (SELECT count(*) FROM gate)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((needs, gates), (0, 0));
    }

    #[test]
    fn a_file_at_version_4_gains_where_a_task_starts_and_its_tasks_start_from_nothing_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        for version in [VERSION_1, VERSION_2, VERSION_3, VERSION_4] {
            old.execute_batch(version).unwrap();
        }
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let starts_from: Option<String> = conn
            .query_row("SELECT starts_from FROM task", [], |row| row.get(0))
            .unwrap();
        assert_eq!(starts_from, None);
    }

    #[test]
    fn a_task_starts_from_a_full_commit_id_written_once() {
        let (_dir, conn) = fresh();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        for refused_sha in ["main", "0123456", &sha.to_uppercase()] {
            assert!(
                refused(
                    &conn,
                    &format!(
                        "INSERT INTO task (title, state, created_at, starts_from) VALUES ('c', 'queued', 0, '{refused_sha}')"
                    )
                )
                .contains("CHECK"),
                "{refused_sha}"
            );
        }
        conn.execute(
            "INSERT INTO task (title, state, created_at, starts_from) VALUES ('c', 'queued', 0, ?1)",
            params![sha],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE task SET starts_from = NULL WHERE title = 'c'"
            )
            .contains("keeps the commit it starts from")
        );
    }

    #[test]
    fn a_file_at_version_5_gains_payload_key_labels_and_priority_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        for version in [VERSION_1, VERSION_2, VERSION_3, VERSION_4, VERSION_5] {
            old.execute_batch(version).unwrap();
        }
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: (String, Option<String>, i64, i64) = conn
            .query_row(
                "SELECT payload, key, priority, (SELECT count(*) FROM label) FROM task",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (String::from("null"), None, 0, 0));
    }

    #[test]
    fn a_task_keeps_its_payload_and_key_and_its_labels_are_names() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO task (title, state, created_at, payload, key) VALUES ('p', 'queued', 0, '{\"function\":\"clamp\"}', 'toy/clamp')",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "INSERT INTO task (title, state, created_at, payload) VALUES ('q', 'queued', 0, '{not json')"
            )
            .contains("CHECK")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO task (title, state, created_at, key) VALUES ('q', 'queued', 0, '')"
            )
            .contains("CHECK")
        );
        assert!(
            refused(&conn, "UPDATE task SET payload = '1' WHERE title = 'p'")
                .contains("keeps the payload")
        );
        assert!(
            refused(&conn, "UPDATE task SET key = 'toy/roman' WHERE title = 'p'")
                .contains("keeps the key")
        );
        conn.execute("UPDATE task SET priority = 5 WHERE title = 'p'", [])
            .unwrap();
        conn.execute("INSERT INTO label (task, name) VALUES (1, 'gpu-2')", [])
            .unwrap();
        for sql in [
            "INSERT INTO label (task, name) VALUES (1, 'gpu-2')",
            "INSERT INTO label (task, name) VALUES (1, 'GPU')",
            "INSERT INTO label (task, name) VALUES (1, '')",
            "INSERT INTO label (task, name) VALUES (1, '-gpu')",
            "INSERT INTO label (task, name) VALUES (9, 'gpu')",
        ] {
            refused(&conn, sql);
        }
    }

    #[test]
    fn a_file_at_version_6_gains_the_schedule_table_and_keeps_its_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = Connection::open(&path).unwrap();
        for version in [
            VERSION_1, VERSION_2, VERSION_3, VERSION_4, VERSION_5, VERSION_6,
        ] {
            old.execute_batch(version).unwrap();
        }
        old.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![STORE_ID_KEY, Uuid::from_u128(7).to_string()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let found: (i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM task), (SELECT count(*) FROM schedule), user_version FROM pragma_user_version",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(found, (1, 0, VERSION));
    }

    #[test]
    fn a_schedule_row_ends_only_a_run_it_took_and_its_run_only_rises() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('file-unwritten', 1, 'a', 0)",
            [],
        )
        .unwrap();
        for sql in [
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('Upper', 1, 'a', 0)",
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('-dash', 1, 'a', 0)",
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('zero', 0, 'a', 0)",
            "UPDATE schedule SET ended_run = 2, ended_at = 5",
            "UPDATE schedule SET ended_run = 1",
            "UPDATE schedule SET error = 'boom'",
        ] {
            assert!(refused(&conn, sql).contains("CHECK"), "{sql}");
        }
        conn.execute(
            "UPDATE schedule SET ended_run = 1, ended_at = 5, error = 'boom'",
            [],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE schedule SET run = 1").contains("higher run number"),
            "a run is never taken twice under one number"
        );
        conn.execute("UPDATE schedule SET run = 2, started_at = 9", [])
            .unwrap();
    }
}
