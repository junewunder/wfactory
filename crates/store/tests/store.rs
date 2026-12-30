#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};

use jiff::Timestamp;
use machines::job;
use rusqlite::StatementStatus;
use serde_json::json;
use store::{Error, Moved, Store};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use uuid::Uuid;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

struct Db {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Db { _dir: dir, path }
    }

    fn in_a_folder_named(name: &str) -> Db {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("state.db");
        Db { _dir: dir, path }
    }

    fn count(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(String, Fields)>>>);

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().name().to_owned(), fields));
    }
}

#[test]
fn the_first_open_keeps_the_id_it_was_given_and_later_opens_read_it_back() {
    let db = Db::new();
    let first = Store::open(&db.path, id(7)).unwrap();
    assert_eq!(first.id(), id(7));
    drop(first);
    let again = Store::open(&db.path, id(8)).unwrap();
    assert_eq!(again.id(), id(7));
}

#[test]
fn two_opens_of_a_brand_new_file_at_once_both_succeed_with_one_id() {
    for _ in 0..20 {
        let db = Db::new();
        let path: &Path = &db.path;
        let barrier = Barrier::new(2);
        let ids: Vec<Uuid> = std::thread::scope(|scope| {
            let handles: Vec<_> = [1, 2]
                .into_iter()
                .map(|n| {
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        Store::open(path, id(n)).unwrap().id()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        assert_eq!(ids[0], ids[1]);
    }
}

#[test]
fn a_newer_schema_is_refused() {
    let db = Db::new();
    drop(Store::open(&db.path, id(1)).unwrap());
    rusqlite::Connection::open(&db.path)
        .unwrap()
        .pragma_update(None, "user_version", store::SCHEMA_VERSION + 1)
        .unwrap();
    let refused = Store::open(&db.path, id(1)).err().unwrap();
    assert!(
        matches!(
            refused,
            Error::SchemaTooNew { found, supported, .. }
                if found == store::SCHEMA_VERSION + 1 && supported == store::SCHEMA_VERSION
        ),
        "{refused:?}"
    );
}

impl Db {
    fn move_to(&self, version: i64) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
    }
}

const MOVED: Moved = Moved {
    found: store::SCHEMA_VERSION + 1,
    understood: store::SCHEMA_VERSION,
};

#[test]
fn a_store_reporting_moves_refuses_both_doors_once_its_version_moved_and_opens_them_when_it_is_back()
 {
    let db = Db::new();
    let mut store = Store::open(&db.path, id(1)).unwrap().reporting_moves();
    assert_eq!(store.moved().unwrap(), None);
    db.move_to(MOVED.found);
    assert_eq!(store.moved().unwrap(), Some(MOVED));
    assert!(
        matches!(store.sql(), Err(Error::Moved(moved)) if moved == MOVED),
        "sql() refuses"
    );
    assert!(
        matches!(store.change(), Err(Error::Moved(moved)) if moved == MOVED),
        "change() refuses"
    );
    assert!(
        matches!(store.transitions("job", 1), Err(Error::Moved(moved)) if moved == MOVED),
        "a read through the store refuses"
    );
    let said = Error::Moved(MOVED).to_string();
    assert!(
        said.contains(&format!(
            "moved to schema version {} under this process, whose wf build understands {}",
            MOVED.found, MOVED.understood
        )) && said.contains("a newer wf build is in use and picks up what this process held"),
        "{said}"
    );
    db.move_to(store::SCHEMA_VERSION);
    assert!(store.sql().is_ok());
    store.change().unwrap().commit().unwrap();
}

#[test]
fn a_store_older_than_the_build_is_said_to_wait_for_its_upgrade_and_not_to_be_in_use_by_a_newer_build()
 {
    let db = Db::new();
    let last = "run_environment";
    store::create_as_of(&db.path, id(1), last).unwrap();
    let Some(Error::Moved(older)) = Store::open_to_read(&db.path).err() else {
        panic!("a store that is not upgraded yet was opened to read");
    };
    assert_eq!(
        older,
        Moved {
            found: store::schema_with(last).unwrap(),
            understood: store::SCHEMA_VERSION,
        }
    );
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || older.log_the_end());
    let events = capture.0.lock().unwrap();
    let (name, fields) = &events[0];
    assert_eq!(name, "store.moved");
    for said in [Error::Moved(older).to_string(), fields["why"].clone()] {
        assert!(
            said.starts_with(&format!(
                "the state database is at schema version {} and has not been upgraded yet to version {}",
                older.found, older.understood
            )),
            "{said}"
        );
        assert!(!said.contains("newer wf build"), "{said}");
    }
}

#[test]
fn a_store_asked_whether_it_moved_answers_without_ending_the_process() {
    let db = Db::new();
    let store = Store::open(&db.path, id(1)).unwrap();
    db.move_to(MOVED.found);
    assert_eq!(store.moved().unwrap(), Some(MOVED));
}

const DOOR_ENV: &str = "STORE_TEST_DOOR";
const DB_ENV: &str = "STORE_TEST_DB";
const THROUGH_A_DOOR: &str =
    "a_store_whose_version_moved_is_touched_through_the_door_named_in_the_environment";

#[test]
#[ignore = "run in a child process by a_store_whose_version_moved_ends_the_process_at_either_door_with_status_75_and_says_why"]
fn a_store_whose_version_moved_is_touched_through_the_door_named_in_the_environment() {
    let path = PathBuf::from(std::env::var_os(DB_ENV).unwrap());
    let mut store = Store::open(&path, id(1)).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", MOVED.found)
        .unwrap();
    let door = std::env::var(DOOR_ENV).unwrap();
    let returned = match door.as_str() {
        "sql" => store.sql().map(|_| ()),
        "change" => store.change().map(|_| ()),
        other => panic!("no door {other}"),
    };
    panic!("the {door} door returned {returned:?} instead of ending the process");
}

#[test]
fn a_store_whose_version_moved_ends_the_process_at_either_door_with_status_75_and_says_why() {
    for door in ["sql", "change"] {
        let db = Db::new();
        drop(Store::open(&db.path, id(1)).unwrap());
        let ended = std::process::Command::new(os::executable().unwrap())
            .args(["--exact", THROUGH_A_DOOR, "--ignored", "--nocapture"])
            .env(DB_ENV, &db.path)
            .env(DOOR_ENV, door)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ended.stderr);
        assert_eq!(
            ended.status.code(),
            Some(i32::from(store::MOVED_EXIT)),
            "{door}: {ended:?}"
        );
        assert_eq!(store::MOVED_EXIT, os::LOOK_AGAIN_EXIT);
        assert!(
            said.contains(&format!(
                "{MOVED}; this process ends with status 75. A run on this wf build stays down until up from the newer wf build moves it there"
            )),
            "{door}: {said}"
        );
        assert!(
            !said.contains("started again from the installed wf build"),
            "a keeper's unit names its own pinned wf build, so nothing starts the installed one: {said}"
        );
    }
}

#[test]
fn a_committed_transition_is_one_row_and_one_log_event_after_the_commit() {
    let db = Db::new();
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || {
        let mut store = Store::open(&db.path, id(1)).unwrap();
        let mut change = store.change().unwrap();
        let to = change
            .transition(
                4,
                job::State::Launching,
                job::Event::Started,
                "jobs",
                "running as pid 9",
                json!({"pid": 9}),
                at(1),
            )
            .unwrap();
        assert_eq!(to, job::State::Running);
        assert!(capture.0.lock().unwrap().is_empty());
        change.commit().unwrap();
        let history = store.transitions("job", 4).unwrap();
        assert_eq!(history.len(), 1);
        let row = &history[0];
        assert_eq!(
            (
                row.machine.as_str(),
                row.subject,
                row.from.as_str(),
                row.event.as_str(),
                row.to.as_str(),
                row.actor.as_str(),
                row.note.as_str(),
                row.at
            ),
            (
                "job",
                4,
                "launching",
                "started",
                "running",
                "jobs",
                "running as pid 9",
                at(1)
            )
        );
        assert_eq!(row.detail, json!({"pid": 9}));
        assert!(store.transitions("unit", 4).unwrap().is_empty());
    });
    let events = capture.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    let (name, fields) = &events[0];
    assert_eq!(name, "transition");
    assert_eq!(fields["machine"], "job");
    assert_eq!(fields["id"], "4");
    assert_eq!(fields["from"], "launching");
    assert_eq!(fields["event"], "started");
    assert_eq!(fields["to"], "running");
    assert_eq!(fields["actor"], "jobs");
    assert_eq!(fields["note"], "running as pid 9");
    assert_eq!(fields["detail"], r#"{"pid":9}"#);
    assert_eq!(
        fields["row"],
        db.count("SELECT id FROM transition").to_string()
    );
    assert_eq!(fields["saved_at"], at(1).as_millisecond().to_string());
}

#[test]
fn the_last_row_before_rows_were_logged_is_saved_with_the_first_change_after_it_and_then_stays() {
    let db = Db::new();
    let mut store = Store::open(&db.path, id(1)).unwrap();
    let start = |store: &mut Store, commits: bool| {
        let mut change = store.change().unwrap();
        let (launching, started) = (job::State::Launching, job::Event::Started);
        change
            .transition(4, launching, started, "jobs", "", json!({}), at(1))
            .unwrap();
        if commits {
            change.commit().unwrap();
        }
    };
    let last_before = |store: &Store| store.last_row_before_rows_were_logged().unwrap();

    start(&mut store, false);
    assert_eq!(last_before(&store), None);
    for _ in 0..2 {
        start(&mut store, true);
        assert_eq!(last_before(&store), Some(0));
    }

    let as_an_older_build_left_it = "DELETE FROM meta WHERE key = 'rows_are_logged_after'";
    store
        .sql()
        .unwrap()
        .execute(as_an_older_build_left_it, [])
        .unwrap();
    for _ in 0..2 {
        start(&mut store, true);
        assert_eq!(last_before(&store), Some(2));
    }
}

#[test]
fn a_change_dropped_before_commit_leaves_no_row_and_no_log() {
    let db = Db::new();
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || {
        let mut store = Store::open(&db.path, id(1)).unwrap();
        let mut change = store.change().unwrap();
        change
            .transition(
                1,
                job::State::Running,
                job::Event::Exited,
                "jobs",
                "",
                json!({}),
                at(1),
            )
            .unwrap();
        drop(change);
    });
    assert!(capture.0.lock().unwrap().is_empty());
    assert_eq!(db.count("SELECT count(*) FROM transition"), 0);
}

#[test]
fn an_illegal_transition_is_refused_and_writes_nothing() {
    let db = Db::new();
    let mut store = Store::open(&db.path, id(1)).unwrap();
    let mut change = store.change().unwrap();
    let refused = change
        .transition(
            1,
            job::State::Exited,
            job::Event::Stop,
            "owner",
            "",
            json!({}),
            at(1),
        )
        .unwrap_err();
    assert!(matches!(refused, Error::Illegal(_)), "{refused:?}");
    assert_eq!(refused.to_string(), "job: cannot stop while exited");
    change.commit().unwrap();
    assert_eq!(db.count("SELECT count(*) FROM transition"), 0);
}

#[test]
fn a_step_is_one_row_per_unit_attempt_and_seq_and_a_submission_names_its_step() {
    let db = Db::new();
    let store = Store::open(&db.path, id(1)).unwrap();
    let conn = store.sql().unwrap();
    conn.execute(
        "INSERT INTO unit (title, state, created_at) VALUES ('t', 'queued', 0)",
        [],
    )
    .unwrap();
    let step = "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, 'session', '{}', 0)";
    conn.execute(step, [0]).unwrap();
    conn.execute(step, [1]).unwrap();
    assert!(conn.execute(step, [1]).is_err());
    assert!(
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (9, 1, 0, 'x', '{}', 0)",
            [],
        )
        .is_err()
    );
    conn.execute(
        "INSERT INTO submission (effect, outcome, report, at) VALUES (1, 'done', 'r', 0)",
        [],
    )
    .unwrap();
    assert!(
        conn.execute(
            "INSERT INTO submission (effect, outcome, report, at) VALUES (99, 'done', 'r', 0)",
            [],
        )
        .is_err()
    );
    assert_eq!(db.count("SELECT count(*) FROM effect"), 2);
    assert_eq!(
        db.count("SELECT count(*) FROM job WHERE tag IS NOT NULL"),
        0
    );
}

#[test]
fn a_step_is_in_flight_until_its_result_is_written_and_the_result_is_written_once() {
    let db = Db::new();
    let store = Store::open(&db.path, id(1)).unwrap();
    let conn = store.sql().unwrap();
    conn.execute(
        "INSERT INTO unit (title, state, created_at) VALUES ('t', 'queued', 0)",
        [],
    )
    .unwrap();
    let born_finished = conn
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, result, ended_at, started_at) VALUES (1, 1, 0, 'x', '{}', '1', 0, 0)",
            [],
        )
        .unwrap_err();
    assert!(
        born_finished
            .to_string()
            .contains("a step row is written in flight"),
        "{born_finished}"
    );
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'x', '{}', 0)",
        [],
    )
    .unwrap();
    let half_ended = conn
        .execute("UPDATE effect SET result = '1' WHERE id = 1", [])
        .unwrap_err();
    assert!(
        half_ended
            .to_string()
            .contains("a step ends with its result: write result and ended_at in one update"),
        "{half_ended}"
    );
    conn.execute(
        "UPDATE effect SET result = '1', ended_at = 5 WHERE id = 1",
        [],
    )
    .unwrap();
    for again in [
        "UPDATE effect SET result = '2', ended_at = 6 WHERE id = 1",
        "UPDATE effect SET result = NULL, ended_at = NULL WHERE id = 1",
        "UPDATE effect SET ended_at = 6 WHERE id = 1",
    ] {
        let refused = conn.execute(again, []).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("a finished step keeps its result"),
            "{again}: {refused}"
        );
    }
    let kept: (String, i64) = conn
        .query_row(
            "SELECT result, ended_at FROM effect WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept, (String::from("1"), 5));
}

#[test]
fn a_unit_holds_a_candidate_exactly_while_it_is_ready_to_land_landing_or_recalling() {
    use machines::unit::{State, holds_a_candidate, is_held};
    use strum::IntoEnumIterator;
    let db = Db::new();
    let store = Store::open(&db.path, id(1)).unwrap();
    let conn = store.sql().unwrap();
    conn.execute(
        "INSERT INTO unit (title, state, created_at) VALUES ('t', 'queued', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks) VALUES (1, 1, 'c', 'b', 0, '{}', '[]')",
        [],
    )
    .unwrap();
    for state in State::iter() {
        let lease = is_held(state).then_some(9);
        let holder = lease.map(|_| "lane");
        let set = |candidate: Option<i64>| {
            conn.execute(
                "UPDATE unit SET state = ?1, holder = ?2, lease_until = ?3, candidate = ?4 WHERE id = 1",
                rusqlite::params![state.to_string(), holder, lease, candidate],
            )
        };
        assert_eq!(
            set(Some(1)).is_ok(),
            holds_a_candidate(state),
            "{state} with a candidate"
        );
        assert_eq!(
            set(None).is_ok(),
            !holds_a_candidate(state),
            "{state} without a candidate"
        );
    }
    let refused_and_landed = conn.execute(
        "UPDATE candidate SET refusal = '{}', landed = 'c' WHERE id = 1",
        [],
    );
    assert!(refused_and_landed.is_err());
}

#[test]
fn a_copy_read_from_a_live_store_holds_its_rows_and_refuses_every_change() {
    let live = Db::new();
    let store = Store::open(&live.path, id(1)).unwrap();
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO meta (key, value) VALUES ('seen', 'by the copy')",
            [],
        )
        .unwrap();
    let copy = live._dir.path().join("copy.db");
    let read = Store::read_a_copy(&live.path, &copy).unwrap();
    assert_eq!(read.id(), id(1));
    let seen: String = read
        .sql()
        .unwrap()
        .query_row("SELECT value FROM meta WHERE key = 'seen'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(seen, "by the copy");
    assert!(
        read.sql()
            .unwrap()
            .execute("DELETE FROM meta WHERE key = 'seen'", [])
            .is_err()
    );
    assert_eq!(
        live.count("SELECT count(*) FROM meta WHERE key = 'seen'"),
        1
    );
}

#[test]
fn a_store_opened_to_read_follows_the_live_one_and_refuses_every_change() {
    let live = Db::new();
    let writer = Store::open(&live.path, id(1)).unwrap();
    let mut read = Store::open_to_read(&live.path).unwrap();
    assert_eq!(read.id(), id(1));
    assert_eq!(read.state_dir(), writer.state_dir());
    writer
        .sql()
        .unwrap()
        .execute("INSERT INTO meta (key, value) VALUES ('seen', 'later')", [])
        .unwrap();
    let seen: String = read
        .sql()
        .unwrap()
        .query_row("SELECT value FROM meta WHERE key = 'seen'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(seen, "later");
    assert!(
        read.sql()
            .unwrap()
            .execute("DELETE FROM meta WHERE key = 'seen'", [])
            .is_err()
    );
    let change = read.change().unwrap();
    assert!(change.sql().execute("DELETE FROM meta", []).is_err());
    drop(change);
    live.move_to(MOVED.found);
    assert!(matches!(
        Store::open_to_read(&live.path),
        Err(Error::Moved(moved)) if moved == MOVED
    ));
}

#[test]
fn sqlite_counts_no_memory_so_threads_with_stores_of_their_own_never_wait_for_one_another() {
    let counts_none: bool = rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row(
            "SELECT sqlite_compileoption_used('DEFAULT_MEMSTATUS=0')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        counts_none,
        "set LIBSQLITE3_FLAGS = \"-DSQLITE_DEFAULT_MEMSTATUS=0\" under [env] in .cargo/config.toml: without it every allocation of SQLite takes one lock of the whole process, and the tests of wf take several times the processor time"
    );
}

fn files_in(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let modified = path.metadata().unwrap().modified().unwrap();
            let bytes = std::fs::read(&path).unwrap();
            (path, (bytes, modified))
        })
        .collect()
}

fn see(store: &Store, value: &str) {
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('seen', ?1)",
            [value],
        )
        .unwrap();
}

fn seen(live: &Path) -> (String, i64) {
    let scratch = tempfile::tempdir().unwrap();
    let untouched = Store::open_untouched(live, scratch.path()).unwrap();
    let seen = untouched
        .store
        .sql()
        .unwrap()
        .query_row("SELECT value FROM meta WHERE key = 'seen'", [], |row| {
            row.get(0)
        })
        .unwrap();
    (seen, untouched.schema)
}

fn seen_untouched(live: &Path) -> (String, i64) {
    let dir = live.parent().unwrap();
    let before = files_in(dir);
    let seen = seen(live);
    assert!(files_in(dir) == before, "reading changed a file beside it");
    seen
}

#[test]
fn a_store_is_read_with_its_last_change_while_open_after_a_kill_and_once_closed() {
    let live = Db::in_a_folder_named("50% of what? #1");
    let writer = Store::open(&live.path, id(1)).unwrap();
    see(&writer, "while open");
    let open = (String::from("while open"), store::SCHEMA_VERSION);
    assert_eq!(seen(&live.path), open);

    let killed = Db::new();
    for part in ["", "-wal"] {
        let beside = |path: &Path| PathBuf::from(format!("{}{part}", path.display()));
        std::fs::copy(beside(&live.path), beside(&killed.path)).unwrap();
    }
    assert_eq!(seen_untouched(&killed.path), open);

    see(&writer, "closed");
    drop(writer);
    let closed = (String::from("closed"), store::SCHEMA_VERSION);
    assert_eq!(seen_untouched(&live.path), closed);
}

#[test]
fn an_older_store_is_read_as_a_migrated_copy_and_a_newer_one_is_refused_and_neither_changes() {
    let live = Db::new();
    see(&Store::open(&live.path, id(1)).unwrap(), "older");
    store::rewrite_as_of(&live.path, "step_build").unwrap();
    let (seen, schema) = seen_untouched(&live.path);
    assert_eq!(seen, "older");
    assert!(schema < store::SCHEMA_VERSION, "{schema}");

    let newer = Db::new();
    drop(Store::open(&newer.path, id(1)).unwrap());
    newer.move_to(store::SCHEMA_VERSION + 1);
    let before = files_in(newer.path.parent().unwrap());
    let scratch = tempfile::tempdir().unwrap();
    assert!(matches!(
        Store::open_untouched(&newer.path, scratch.path()),
        Err(Error::SchemaTooNew { .. })
    ));
    assert_eq!(
        store::opened_by_untouched(&newer.path, scratch.path()).unwrap(),
        store::OpenedBy::Neither(store::NotOpened {
            found: store::SCHEMA_VERSION + 1,
            open_run: None,
        })
    );
    assert!(files_in(newer.path.parent().unwrap()) == before);
}

#[test]
fn a_statement_kept_prepared_is_compiled_once_whatever_values_it_is_given() {
    let db = Db::new();
    let store = Store::open(&db.path, id(1)).unwrap();
    let read_only = store.read_only().unwrap();
    for conn in [store.sql().unwrap(), &read_only] {
        let mut asked = conn
            .prepare("SELECT key FROM meta WHERE key GLOB ?1")
            .unwrap();
        for pattern in ["none-a*", "none-b*", "none-c*"] {
            assert!(!asked.exists([pattern]).unwrap());
        }
        assert_eq!(asked.get_status(StatementStatus::RePrepare), 0);
    }
}
