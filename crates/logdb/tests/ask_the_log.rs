#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use logdb::{Error, Reader};
use rusqlite::Connection;

const NOW: i64 = 1_800_000_000_123_456;
const HOUR: i64 = 3_600_000_000;

fn reader(dir: &Path) -> Reader {
    let (log, state) = (dir.join("log.db"), dir.join("state.db"));
    let (_layer, guard) =
        logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
    drop(guard);
    store::Store::open(&state, uuid::Uuid::nil()).unwrap();
    for hours in [1, 3] {
        let at = NOW - hours * HOUR;
        Connection::open(&log)
            .unwrap()
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 't', 'n', 'i', '{}')",
                [at],
            )
            .unwrap();
        Connection::open(&state)
            .unwrap()
            .execute(
                "INSERT INTO unit (title, state, created_at) VALUES ('Fold the map', 'queued', ?1)",
                [at.div_euclid(1000)],
            )
            .unwrap();
    }
    Reader::open(&log, Some(&state))
        .unwrap()
        .with_ago_counted_from(NOW)
}

fn refusal(reader: &Reader, sql: &str) -> String {
    reader.query(sql).unwrap_err().to_string()
}

#[test]
fn a_missing_column_is_answered_with_those_of_the_tables_the_query_names_closest_first() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    for (sql, begins) in [
        (
            "select created from event",
            "event has at (time in microseconds), ",
        ),
        (
            "SELECT e.created_at FROM event e",
            "event has at (time in microseconds), ",
        ),
        ("SELECT time FROM event", "event has at (time in micros"),
        (
            "SELECT created FROM state.unit",
            "state.unit has created_at (time in milliseconds), ",
        ),
        ("SELECT titel FROM unit", "state.unit has title, "),
        ("SELECT feilds FROM unit, event", "event has fields, "),
    ] {
        let said = refusal(&reader, sql);
        let (error, exist) = said.split_once('\n').unwrap();
        assert!(error.contains("no such column: "), "{sql}: {said}");
        assert!(exist.starts_with(begins), "{sql}: {said}");
    }
    let both = refusal(&reader, "SELECT feilds FROM unit, event");
    assert!(both.contains("\nstate.unit has "), "{both}");
}

#[test]
fn a_missing_table_is_answered_with_the_tables_there_are_closest_first() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    for (sql, first) in [
        ("SELECT * FROM units", "state.unit"),
        ("SELECT * FROM state.jobs", "state.job"),
        ("SELECT * FROM events", "event"),
    ] {
        let said = refusal(&reader, sql);
        let begins = format!("the tables and views are {first}, ");
        assert!(said.contains("no such table: "), "{sql}: {said}");
        assert!(said.contains(&begins), "{sql}: {said}");
    }
    let said = refusal(&reader, "SELECT created");
    assert!(said.contains("the tables and views are "), "{said}");
}

#[test]
fn an_error_that_names_no_missing_table_or_column_stays_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    for sql in ["SELEC 1", "DELETE FROM event", "DELETE FROM state.unit"] {
        let refused = reader.query(sql).unwrap_err();
        assert!(matches!(refused, Error::Sqlite(_)), "{sql}: {refused}");
    }
}

#[test]
fn the_same_moment_reads_the_same_in_both_databases() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    let rows = reader
        .query("SELECT local_time(at) FROM event ORDER BY at")
        .unwrap()
        .rows;
    let stored_in_millis = reader
        .query("SELECT local_time(created_at) FROM state.unit ORDER BY created_at")
        .unwrap()
        .rows;
    assert_eq!(rows, stored_in_millis);
    let expected = jiff::Timestamp::from_microsecond(NOW - 3 * HOUR)
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    assert_eq!(rows[0][0], expected);
    let nothing = reader.query("SELECT local_time(NULL)").unwrap().rows;
    assert!(nothing[0][0].is_null());
}

#[test]
fn ago_counts_in_the_unit_of_the_tables_the_query_reads_and_asks_when_that_is_unclear() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    let value = |sql: &str| reader.query(sql).unwrap().rows[0][0].as_i64().unwrap();
    for sql in [
        "SELECT count(*) FROM event WHERE at >= ago('2h')",
        "SELECT count(*) FROM state.unit WHERE created_at >= ago('2h')",
        "SELECT count(*) FROM event, state.unit WHERE at >= ago('2h', 'us') AND created_at >= ago('120m', 'ms')",
    ] {
        assert_eq!(value(sql), 1, "{sql}");
    }
    assert_eq!(value("SELECT ago('2d', 'us')"), NOW - 48 * HOUR);
    for (sql, says) in [
        ("SELECT ago('2h')", "ago needs the unit"),
        (
            "SELECT 1 FROM event, state.unit WHERE at >= ago('2h')",
            "ago('2h', 'ms') in milliseconds for the state",
        ),
        (
            "SELECT count(*) FROM (SELECT at FROM event WHERE level = 'WARN') e, state.unit u WHERE u.created_at >= ago('2h')",
            "ago needs the unit",
        ),
        ("SELECT ago('soon', 'ms')", "such as 90s, 30m, 2h or 7d"),
        ("SELECT ago('2h', 'hours')", "ago takes text such as"),
        ("SELECT ago(2, 'ms')", "ago takes text such as"),
    ] {
        let said = refusal(&reader, sql);
        assert!(said.contains(says), "{sql}: {said}");
    }
}

#[test]
fn the_minutes_of_job_memory_are_read_and_counted_as_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    let state = Connection::open(dir.path().join("state.db")).unwrap();
    state.pragma_update(None, "foreign_keys", false).unwrap();
    for hours in [1, 3] {
        state
            .execute(
                "INSERT INTO job_memory (job, minute, most) VALUES (1, ?1, ?2)",
                [(NOW - hours * HOUR).div_euclid(60_000_000), hours],
            )
            .unwrap();
    }
    for sql in [
        "SELECT max(most) FROM state.job_memory WHERE minute >= ago('2h')",
        "SELECT max(most) FROM state.job_memory, event WHERE minute >= ago('2h', 'min')",
        "SELECT most FROM state.job_memory WHERE local_time(minute) = local_time(ago('1h', 'ms') / 60000 * 60000)",
    ] {
        assert_eq!(reader.query(sql).unwrap().rows, [[1]], "{sql}");
    }
    let said = refusal(
        &reader,
        "SELECT most FROM state.job_memory, state.unit WHERE minute >= ago('2h')",
    );
    assert!(
        said.contains("ago('2h', 'min') in minutes for state.job_memory"),
        "{said}"
    );
}

#[test]
fn local_time_refuses_a_number_that_is_no_time_in_a_unit_it_knows() {
    let dir = tempfile::tempdir().unwrap();
    let reader = reader(dir.path());
    for number in ["5", "-5", "1800000000"] {
        let said = refusal(&reader, &format!("SELECT local_time({number})"));
        let says = format!("local_time cannot tell the unit of {number}: ");
        assert!(said.contains(&says), "{said}");
    }
}
