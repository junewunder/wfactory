#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::job;
use rusqlite::Connection;
use serde_json::json;
use store::Store;

struct Run {
    dir: tempfile::TempDir,
    store: Store,
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn logs(log: &Path, work: impl FnOnce()) {
    let (layer, guard) = logdb::open(log, String::from("alive"), |error| {
        panic!("the log writer failed: {error}")
    })
    .unwrap();
    test_log::captured_by(layer, work);
    drop(guard);
}

fn starts(store: &mut Store, job: i64, second: i64) {
    let mut change = store.change().unwrap();
    change
        .transition(
            job,
            job::State::Launching,
            job::Event::Started,
            "jobs",
            "running as pid 9",
            json!({"pid": 9, "was": "kept out of the log"}),
            at(second),
        )
        .unwrap();
    change.commit().unwrap();
}

impl Run {
    fn new() -> Run {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let run = Run { dir, store };
        logs(&run.log(), || {});
        run
    }

    fn compared() -> Run {
        let run = Run::new();
        assert_eq!(run.adds_what_was_saved_before(0), 0);
        run
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("log.db")
    }

    fn saves_and_logs(&mut self, job: i64, second: i64) {
        let log = self.log();
        logs(&log, || starts(&mut self.store, job, second));
    }

    fn saves_and_is_killed(&mut self, job: i64, second: i64) {
        starts(&mut self.store, job, second);
    }

    fn logs_lines_of_nothing_saved(&self, lines: usize) {
        logs(&self.log(), || {
            for _ in 0..lines {
                tracing::debug!("beat");
            }
        });
    }

    fn adds_what_was_saved_before(&self, second: i64) -> usize {
        let sql = self.store.sql().unwrap();
        logdb::add_left_out(&self.log(), sql, at(second), store::detail_as_logged).unwrap()
    }

    fn edits_the_log(&self, sql: &str) {
        let log = Connection::open(self.log()).unwrap();
        assert!(log.execute(sql, []).unwrap() > 0, "{sql}");
    }

    fn lines(&self) -> Vec<(i64, i64, bool)> {
        Connection::open(self.log())
            .unwrap()
            .prepare(
                "SELECT json_extract(fields, '$.id'), at,
                        coalesce(json_extract(fields, '$.added_later'), 0)
                 FROM event WHERE name = 'transition' ORDER BY 1, 2",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn jobs_logged_and_whether_later(&self) -> Vec<(i64, bool)> {
        self.lines()
            .into_iter()
            .map(|(job, _, later)| (job, later))
            .collect()
    }
}

#[test]
fn a_change_left_out_is_added_once_as_it_would_have_been_logged_at_the_time_it_was_saved() {
    let mut run = Run::compared();
    run.saves_and_logs(1, 1);
    run.saves_and_is_killed(2, 2);
    run.saves_and_logs(3, 3);

    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.adds_what_was_saved_before(60), 0);

    assert_eq!(
        run.jobs_logged_and_whether_later(),
        [(1, false), (2, true), (3, false)]
    );
    assert_eq!(run.lines()[1].1, at(2).as_microsecond());
    let fields = |job: i64| -> serde_json::Value {
        let text: String = Connection::open(run.log())
            .unwrap()
            .query_row(
                "SELECT json_remove(fields, '$.id', '$.row', '$.saved_at', '$.added_later')
                 FROM event WHERE name = 'transition' AND json_extract(fields, '$.id') = ?1",
                [job],
                |row| row.get(0),
            )
            .unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let mut logged_by_a_live_process = fields(1);
    logged_by_a_live_process["detail"] = json!(r#"{"pid":9}"#);
    assert_eq!(fields(2), logged_by_a_live_process);
}

#[test]
fn a_change_just_saved_is_left_to_the_process_that_saved_it() {
    let mut run = Run::compared();
    run.saves_and_is_killed(1, 5);
    assert_eq!(run.adds_what_was_saved_before(5), 0);
    assert_eq!(run.lines(), []);
    assert_eq!(run.adds_what_was_saved_before(6), 1);
}

#[test]
fn a_process_that_only_stalled_before_it_logged_does_not_log_a_change_a_second_time() {
    let mut run = Run::compared();
    let log = run.log();
    logs(&log, || {
        let writes_wait = Connection::open(&log).unwrap();
        writes_wait.execute_batch("BEGIN IMMEDIATE").unwrap();
        starts(&mut run.store, 1, 1);
        writes_wait
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields)
                 VALUES (?1, 'INFO', 'store', 'transition', 'unknown', ?2)",
                rusqlite::params![
                    at(1).as_microsecond(),
                    json!({"id": 1, "row": 1, "saved_at": at(1).as_millisecond(), "added_later": true})
                        .to_string()
                ],
            )
            .unwrap();
        writes_wait.execute_batch("COMMIT").unwrap();
    });
    assert_eq!(run.jobs_logged_and_whether_later(), [(1, true)]);
}

#[test]
fn nothing_saved_before_the_first_comparison_or_by_a_store_that_was_since_replaced_is_added() {
    let mut run = Run::new();
    run.saves_and_is_killed(1, 1);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    run.saves_and_is_killed(2, 2);
    run.edits_the_log("UPDATE state_compared SET saved_at = saved_at + 1");
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(run.lines(), []);

    run.saves_and_is_killed(3, 3);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.jobs_logged_and_whether_later(), [(3, true)]);
}

#[test]
fn a_line_of_a_build_that_logged_no_row_counts_as_logged() {
    let mut run = Run::compared();
    run.saves_and_logs(1, 1);
    run.edits_the_log(
        "UPDATE event SET fields = json_remove(fields, '$.row', '$.saved_at') WHERE name = 'transition'",
    );
    run.saves_and_is_killed(2, 2);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.jobs_logged_and_whether_later(), [(1, false), (2, true)]);
}

#[test]
fn changes_are_neither_lost_nor_added_twice_once_the_log_is_read_from_a_later_event() {
    let mut run = Run::compared();
    let last_event_read = |run: &Run| -> i64 {
        Connection::open(run.log())
            .unwrap()
            .query_row("SELECT last_event FROM state_compared", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    run.saves_and_logs(1, 1);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(last_event_read(&run), 0);
    run.logs_lines_of_nothing_saved(1000);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(last_event_read(&run), 1001);

    logdb::remove(&run.log(), &(500..=1001).collect::<Vec<_>>()).unwrap();
    run.saves_and_logs(2, 2);
    run.saves_and_is_killed(3, 3);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(
        run.jobs_logged_and_whether_later(),
        [(1, false), (2, false), (3, true)]
    );
}
