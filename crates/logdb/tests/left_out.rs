#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::{job, unit};
use rusqlite::Connection;
use serde_json::json;
use store::Store;

struct Run {
    dir: tempfile::TempDir,
    store: Store,
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + second).unwrap()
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

fn renews(store: &mut Store, second: i64) {
    let mut change = store.change().unwrap();
    change
        .transition(
            7,
            unit::State::Claimed,
            unit::Event::Renew,
            "lane-1",
            "",
            json!({}),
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

    fn compares(&self, second: i64) -> Result<usize, logdb::Error> {
        let Some(after_row) = self.store.last_row_before_rows_were_logged().unwrap() else {
            return Ok(0);
        };
        let sql = self.store.sql().unwrap();
        logdb::add_left_out(
            &self.log(),
            sql,
            after_row,
            at(second),
            store::detail_as_logged,
        )
    }

    fn adds_what_was_saved_before(&self, second: i64) -> usize {
        self.compares(second).unwrap()
    }

    fn all_so_far_was_of_a_build_that_logged_no_row(&self) {
        self.forgets_where_rows_began_to_be_logged();
        self.lines_so_far_name_no_row();
    }

    fn forgets_where_rows_began_to_be_logged(&self) {
        let forgets = "DELETE FROM meta WHERE key = 'rows_are_logged_after'";
        let state = self.store.sql().unwrap();
        assert_eq!(state.execute(forgets, []).unwrap(), 1);
    }

    fn lines_so_far_name_no_row(&self) {
        self.edits_the_log(
            "UPDATE event SET at = json_extract(fields, '$.saved_at') * 1000,
                              fields = json_remove(fields, '$.row', '$.saved_at')
             WHERE name = 'transition' AND json_extract(fields, '$.row')",
        );
    }

    fn compared_up_to(&self) -> Option<i64> {
        Connection::open(self.log())
            .unwrap()
            .query_row(
                "SELECT max(json_extract(fields, '$.row')) FROM event WHERE name = 'log.compared'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn renewals_logged_and_whether_later(&self) -> Vec<(i64, bool)> {
        Connection::open(self.log())
            .unwrap()
            .prepare(
                "SELECT coalesce(json_extract(fields, '$.saved_at') / 1000, at / 1000000) - ?1,
                        coalesce(json_extract(fields, '$.added_later'), 0)
                 FROM event WHERE name = 'transition' AND json_extract(fields, '$.event') = 'renew'
                 ORDER BY 1",
            )
            .unwrap()
            .query_map([at(0).as_second()], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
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
    let mut run = Run::new();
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
    let mut run = Run::new();
    run.saves_and_is_killed(1, 5);
    assert_eq!(run.adds_what_was_saved_before(5), 0);
    assert_eq!(run.lines(), []);
    assert_eq!(run.adds_what_was_saved_before(6), 1);
}

#[test]
fn a_process_that_only_stalled_before_it_logged_does_not_log_a_change_a_second_time() {
    let mut run = Run::new();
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
fn a_change_left_out_is_still_added_after_the_first_comparison_failed() {
    let mut run = Run::new();
    run.saves_and_is_killed(1, 1);
    run.forgets_where_rows_began_to_be_logged();
    run.saves_and_is_killed(2, 2);

    let writes_wait = Connection::open(run.log()).unwrap();
    writes_wait.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refused = os::busy_for_at_most(std::time::Duration::ZERO, || run.compares(60));
    assert!(
        matches!(refused, Err(logdb::Error::Sqlite(_))),
        "{refused:?}"
    );
    drop(writes_wait);
    run.saves_and_is_killed(3, 3);

    assert_eq!(run.adds_what_was_saved_before(60), 2);
    assert_eq!(
        run.jobs_logged_and_whether_later(),
        [(2, true), (3, true)],
        "what an older build left out stays out, and nothing after it does"
    );
}

#[test]
fn each_line_of_a_build_that_logged_no_row_stands_for_one_change() {
    let mut run = Run::new();
    let log = run.log();
    logs(&log, || renews(&mut run.store, 1));
    run.all_so_far_was_of_a_build_that_logged_no_row();
    logs(&log, || renews(&mut run.store, 2));
    logs(&log, || renews(&mut run.store, 3));
    run.lines_so_far_name_no_row();
    renews(&mut run.store, 4);
    logs(&log, || renews(&mut run.store, 5));
    run.lines_so_far_name_no_row();
    renews(&mut run.store, 6);
    logs(&log, || renews(&mut run.store, 7));

    assert_eq!(run.adds_what_was_saved_before(60), 2);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(
        run.renewals_logged_and_whether_later(),
        [
            (1, false),
            (2, false),
            (3, false),
            (4, true),
            (5, false),
            (6, true),
            (7, false)
        ]
    );

    logs(&log, || renews(&mut run.store, 8));
    run.lines_so_far_name_no_row();
    renews(&mut run.store, 9);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(
        run.renewals_logged_and_whether_later()[7..],
        [(8, false), (9, true)]
    );
}

#[test]
fn a_log_of_a_newer_version_is_refused_and_left_as_it_is() {
    let mut run = Run::new();
    run.saves_and_is_killed(1, 1);
    let set_version = |version: i64| {
        Connection::open(run.log())
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
    };
    set_version(logdb::SCHEMA_VERSION + 1);
    let refused = run.compares(60);
    assert!(
        matches!(refused, Err(logdb::Error::SchemaTooNew { .. })),
        "{refused:?}"
    );
    assert_eq!((run.lines(), run.compared_up_to()), (vec![], None));

    set_version(logdb::SCHEMA_VERSION);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
}

#[test]
fn a_store_put_back_from_an_earlier_copy_is_compared_from_its_own_starting_point() {
    let mut run = Run::new();
    run.saves_and_logs(1, 1);
    run.saves_and_is_killed(2, 2);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.compared_up_to(), Some(2));

    let state = run.store.sql().unwrap();
    state
        .execute("DELETE FROM transition WHERE id = 2", [])
        .unwrap();
    run.saves_and_is_killed(3, 3);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(
        run.jobs_logged_and_whether_later(),
        [(1, false), (2, true), (3, true)]
    );
}

#[test]
fn a_new_log_is_not_filled_with_what_was_saved_before_it_began() {
    let mut run = Run::new();
    run.saves_and_logs(1, 1);
    std::fs::remove_file(run.log()).unwrap();
    logs(&run.log(), || {
        drop(tracing::info_span!("cmd", command = "status"));
    });
    run.edits_the_log(&format!(
        "UPDATE span SET opened_at = {}",
        at(100).as_microsecond()
    ));
    run.saves_and_is_killed(2, 95);
    assert_eq!(run.adds_what_was_saved_before(200), 1);
    assert_eq!(run.jobs_logged_and_whether_later(), [(2, true)]);
}

#[test]
fn changes_are_neither_lost_nor_added_twice_once_the_log_is_read_from_a_later_event() {
    let mut run = Run::new();
    run.saves_and_logs(1, 1);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(run.compared_up_to(), None);
    run.logs_lines_of_nothing_saved(1000);
    assert_eq!(run.adds_what_was_saved_before(60), 0);
    assert_eq!(run.compared_up_to(), Some(1));

    logdb::remove(&run.log(), &(500..=1001).collect::<Vec<_>>()).unwrap();
    run.saves_and_logs(2, 2);
    run.saves_and_is_killed(3, 3);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(run.compared_up_to(), Some(3));

    run.edits_the_log(
        "DELETE FROM event WHERE id = (SELECT max(id) FROM event WHERE name = 'log.compared')",
    );
    run.saves_and_logs(4, 4);
    run.saves_and_is_killed(5, 5);
    assert_eq!(run.adds_what_was_saved_before(60), 1);
    assert_eq!(
        run.jobs_logged_and_whether_later(),
        [(1, false), (2, false), (3, true), (4, false), (5, true)]
    );
}
