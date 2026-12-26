#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use logdb::{Filter, Reader, Row};
use rusqlite::Connection;

struct Log {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Log {
    fn new() -> Log {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.db");
        Log { _dir: dir, path }
    }

    fn record(&self, invocation: &str, work: impl FnOnce()) {
        record(&self.path, invocation, work);
    }

    fn raw(&self) -> Connection {
        Connection::open(&self.path).unwrap()
    }

    fn strings(&self, sql: &str) -> Vec<String> {
        self.raw()
            .prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn record(path: &Path, invocation: &str, work: impl FnOnce()) {
    let (layer, guard) = logdb::open(path, invocation.to_owned(), |error| {
        panic!("the log writer failed: {error}")
    })
    .unwrap();
    test_log::captured_by(layer, work);
    drop(guard);
}

#[test]
fn what_is_to_be_hidden_is_not_written_where_an_event_quotes_a_call() {
    let log = Log::new();
    let (layer, guard) = logdb::open(&log.path, String::from("one"), |_| {}).unwrap();
    let layer = layer.hiding(logdb::Hides {
        in_a_call: |text| text.replace("marzipan", "[hidden]"),
        in_a_reason: |text| text.replace("marzipan", "[hidden in a reason]"),
    });
    test_log::captured_by(layer, || {
        tracing::debug!(args = "push HEAD:marzipan", dir = "/marzipan", "git.run");
        tracing::warn!(error = "no marzipan", why = %"marzipan failed", dir = "/marzipan", "x");
    });
    drop(guard);
    assert_eq!(
        log.strings("SELECT fields FROM event ORDER BY name"),
        [
            r#"{"args":"push HEAD:[hidden]","dir":"/[hidden]"}"#,
            r#"{"error":"no [hidden in a reason]","why":"[hidden in a reason] failed","dir":"/marzipan"}"#,
        ]
    );
}

#[test]
fn what_is_logged_before_the_log_opens_is_written_once_it_does_and_its_words_are_hidden_only_then()
{
    static HIDDEN: AtomicUsize = AtomicUsize::new(0);
    let log = Log::new();
    let (layer, held) = logdb::hold();
    let layer = layer.hiding(logdb::Hides {
        in_a_call: |text| {
            HIDDEN.fetch_add(1, Ordering::SeqCst);
            text.replace("marzipan", "[hidden]")
        },
        in_a_reason: str::to_owned,
    });
    test_log::captured_by(layer, || {
        tracing::info_span!("early").in_scope(|| {
            tracing::debug!(args = "log marzipan", "git.run");
        });
        assert_eq!(HIDDEN.load(Ordering::SeqCst), 0);
        let guard = held
            .open(&log.path, String::from("one"), |error| panic!("{error}"))
            .unwrap();
        tracing::info!("late");
        drop(guard);
    });
    assert_eq!(HIDDEN.load(Ordering::SeqCst), 1);
    assert_eq!(
        log.strings(
            "SELECT event.name || ' ' || coalesce(span.name, '-') || ' ' || event.fields
             FROM event LEFT JOIN span ON span.id = event.span ORDER BY event.id"
        ),
        [r#"git.run early {"args":"log [hidden]"}"#, "late - {}"]
    );
}

#[test]
fn every_row_carries_the_invocation() {
    let log = Log::new();
    log.record("first", || {
        let span = tracing::info_span!("cmd", command = "add");
        let _entered = span.enter();
        tracing::info!(id = 1, "unit.added");
        tracing::trace!("deep");
    });
    log.record("second", || tracing::warn!("alone"));
    let invocations = log
        .strings("SELECT invocation FROM span UNION ALL SELECT invocation FROM event ORDER BY 1");
    assert_eq!(invocations, vec!["first", "first", "first", "second"]);
}

#[test]
fn a_nested_span_points_at_its_parent_and_an_event_at_its_span() {
    let log = Log::new();
    log.record("one", || {
        let outer = tracing::info_span!("cmd", command = "claim");
        let _outer = outer.enter();
        let inner = tracing::debug_span!("effect", id = 7);
        let _inner = inner.enter();
        tracing::info!("inside");
    });
    let raw = log.raw();
    let (outer, outer_parent): (i64, Option<i64>) = raw
        .query_row(
            "SELECT id, parent FROM span WHERE name = 'cmd'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let (inner, inner_parent): (i64, Option<i64>) = raw
        .query_row(
            "SELECT id, parent FROM span WHERE name = 'effect'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(outer_parent, None);
    assert_eq!(inner_parent, Some(outer));
    let event_span: Option<i64> = raw
        .query_row("SELECT span FROM event WHERE name = 'inside'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(event_span, Some(inner));
}

#[test]
fn a_closed_span_has_its_close_time_and_busy_time() {
    let log = Log::new();
    log.record("one", || {
        let span = tracing::info_span!("work");
        span.in_scope(|| tracing::info!("busy"));
        std::mem::forget(tracing::info_span!("still open at the end"));
    });
    let raw = log.raw();
    let (opened, closed, busy, idle): (i64, Option<i64>, Option<i64>, Option<i64>) = raw
        .query_row(
            "SELECT opened_at, closed_at, busy_ns, idle_ns FROM span WHERE name = 'work'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert!(closed.unwrap() >= opened);
    assert!(busy.unwrap() > 0);
    assert!(idle.unwrap() >= 0);
    let unclosed: (Option<i64>, Option<i64>) = raw
        .query_row(
            "SELECT closed_at, busy_ns FROM span WHERE name = 'still open at the end'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(unclosed, (None, None));
}

#[derive(Debug)]
struct Shape;

#[test]
fn field_types_survive_and_the_message_is_the_name() {
    let log = Log::new();
    log.record("one", || {
        let span = tracing::info_span!("run", attempt = 1_u32, outcome = tracing::field::Empty);
        span.record("outcome", "merged");
        span.record("attempt", 2_u32);
        tracing::info!(
            count = 3,
            big = u64::MAX,
            ratio = 0.5,
            ok = true,
            who = "lane",
            shape = ?Shape,
            shown = %7,
            "measured"
        );
        drop(span);
    });
    let raw = log.raw();
    let types: Vec<(String, String)> = raw
        .prepare("SELECT key, type FROM event, json_each(event.fields) WHERE name = 'measured' ORDER BY key")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let expected = [
        ("big", "integer"),
        ("count", "integer"),
        ("ok", "true"),
        ("ratio", "real"),
        ("shape", "text"),
        ("shown", "text"),
        ("who", "text"),
    ];
    assert_eq!(
        types,
        expected
            .iter()
            .map(|(key, kind)| (key.to_string(), kind.to_string()))
            .collect::<Vec<_>>()
    );
    let (count, shape): (i64, String) = raw
        .query_row(
            "SELECT json_extract(fields, '$.count'), json_extract(fields, '$.shape') FROM event",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((count, shape.as_str()), (3, "Shape"));
    let span_fields: String = raw
        .query_row("SELECT fields FROM span WHERE name = 'run'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(span_fields, r#"{"attempt":2,"outcome":"merged"}"#);
}

#[test]
fn two_writers_at_once_both_land_every_row() {
    let log = Log::new();
    drop(log.raw());
    let path: &Path = &log.path;
    std::thread::scope(|scope| {
        for writer in ["a", "b"] {
            scope.spawn(move || {
                record(path, writer, || {
                    for n in 0..2000 {
                        let span = tracing::info_span!("step", n);
                        span.in_scope(|| tracing::info!(n, "tick"));
                    }
                });
            });
        }
    });
    let counts = log.strings(
        "SELECT invocation || ':' || count(*) FROM event GROUP BY invocation ORDER BY invocation",
    );
    assert_eq!(counts, vec!["a:2000", "b:2000"]);
    let closed = log.strings(
        "SELECT invocation || ':' || count(*) FROM span WHERE closed_at IS NOT NULL GROUP BY invocation ORDER BY invocation",
    );
    assert_eq!(closed, vec!["a:2000", "b:2000"]);
}

#[test]
fn a_log_that_cannot_be_opened_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let refused = logdb::open(dir.path(), String::from("x"), |_| {}).err();
    assert!(
        matches!(refused, Some(logdb::Error::Sqlite(_))),
        "{refused:?}"
    );
}

#[test]
fn a_newer_log_schema_is_refused() {
    let log = Log::new();
    log.record("one", || {});
    log.raw().pragma_update(None, "user_version", 2).unwrap();
    let refused = logdb::open(&log.path, String::from("x"), |_| {}).err();
    assert!(
        matches!(
            refused,
            Some(logdb::Error::SchemaTooNew {
                found: 2,
                supported: 1
            })
        ),
        "{refused:?}"
    );
}

#[test]
fn the_reader_filters_and_refuses_to_write() {
    let log = Log::new();
    log.record("one", || {
        tracing::info!(machine = "unit", id = 1, "transition");
        tracing::info!(machine = "unit", id = 2, "transition");
        tracing::info!(machine = "job", id = 1, "transition");
        tracing::debug!(machine = "unit", id = 1, "detail");
        tracing::warn!("trouble");
    });
    let reader = Reader::open(&log.path, None).unwrap();
    let names = |filter: Filter| -> Vec<(String, i64)> {
        reader
            .events(&filter)
            .unwrap()
            .into_iter()
            .map(|row| (row.name, row.id))
            .collect()
    };
    let all = Filter {
        limit: 50,
        ..Filter::default()
    };
    assert_eq!(
        names(Filter {
            unit: Some(1),
            ..all.clone()
        }),
        vec![(String::from("transition"), 1), (String::from("detail"), 4)]
    );
    assert_eq!(
        names(Filter {
            level: Some(tracing::Level::INFO),
            name: Some(String::from("transition")),
            ..all.clone()
        })
        .len(),
        3
    );
    assert_eq!(
        names(Filter {
            level: Some(tracing::Level::WARN),
            ..all.clone()
        }),
        vec![(String::from("trouble"), 5)]
    );
    let third = reader.events(&all).unwrap()[2].at_micros;
    assert!(
        reader
            .events(&Filter {
                until_micros: Some(third),
                ..all.clone()
            })
            .unwrap()
            .iter()
            .all(|row| row.at_micros <= third)
    );
    assert_eq!(
        names(Filter {
            until_micros: Some(0),
            ..all.clone()
        }),
        vec![]
    );
    assert_eq!(
        names(Filter { limit: 2, ..all }),
        vec![(String::from("detail"), 4), (String::from("trouble"), 5)]
    );
    assert!(reader.query("DELETE FROM event").is_err());
    let left = reader.query("SELECT count(*) AS n FROM event").unwrap();
    assert_eq!(left.columns, vec!["n"]);
    assert_eq!(left.rows, vec![vec![serde_json::Value::from(5)]]);
}

#[test]
fn a_unit_filter_takes_events_carrying_the_unit_and_events_inside_its_spans() {
    let log = Log::new();
    log.record("one", || {
        tracing::info!(machine = "unit", id = 4, "transition");
        tracing::info!(unit = 4, attempt = 1, "step.started");
        tracing::info!(unit = 5, attempt = 1, "step.started");
        let run = tracing::info_span!("run", unit = 4);
        let _run = run.enter();
        let step = tracing::info_span!("step", seq = 0);
        let _step = step.enter();
        tracing::info!(machine = "job", id = 9, "job.launched");
    });
    let reader = Reader::open(&log.path, None).unwrap();
    let names: Vec<String> = reader
        .events(&Filter {
            unit: Some(4),
            limit: 50,
            ..Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(names, ["transition", "step.started", "job.launched"]);
}

#[test]
fn a_unit_filter_also_takes_events_logged_before_units_were_called_units() {
    let log = Log::new();
    log.record("one", || {
        tracing::info!(machine = "task", id = 4, "transition");
        tracing::info!(task = 4, attempt = 1, "step.started");
        tracing::info!(task = 5, attempt = 1, "step.started");
        let run = tracing::info_span!("run", task = 4);
        let _run = run.enter();
        tracing::info!(machine = "job", id = 9, "job.launched");
    });
    let reader = Reader::open(&log.path, None).unwrap();
    let names: Vec<String> = reader
        .events(&Filter {
            unit: Some(4),
            limit: 50,
            ..Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(names, ["transition", "step.started", "job.launched"]);
}

#[test]
fn the_transition_view_shows_the_detail_and_the_attempt_inside_it() {
    let log = Log::new();
    log.record("one", || {
        tracing::info!(
            machine = "unit",
            id = 3,
            from = "queued",
            event = "claim",
            to = "claimed",
            actor = "lane",
            note = "",
            detail = r#"{"attempt":2}"#,
            "transition"
        );
        tracing::info!(
            machine = "job",
            id = 3,
            event = "exited",
            detail = "{}",
            "transition"
        );
    });
    let reader = Reader::open(&log.path, None).unwrap();
    let rows = reader
        .query("SELECT machine, subject, event, detail, attempt FROM transition ORDER BY id")
        .unwrap();
    assert_eq!(
        rows.rows,
        vec![
            vec![
                serde_json::Value::from("unit"),
                serde_json::Value::from(3),
                serde_json::Value::from("claim"),
                serde_json::Value::from(r#"{"attempt":2}"#),
                serde_json::Value::from(2),
            ],
            vec![
                serde_json::Value::from("job"),
                serde_json::Value::from(3),
                serde_json::Value::from("exited"),
                serde_json::Value::from("{}"),
                serde_json::Value::Null,
            ],
        ]
    );
}

#[test]
fn removed_events_leave_nothing_in_the_log_or_its_write_ahead_file_while_a_writer_is_open() {
    let log = Log::new();
    let word = "xylophone";
    record(&log.path, "open", || {
        log.record("words", || {
            for n in 0..200 {
                tracing::info!(n, input = word.repeat(100), "session.tool");
            }
            tracing::info!("unit.added");
        });
        let events: Vec<i64> = Reader::open(&log.path, None)
            .unwrap()
            .events(&Filter {
                name: Some(String::from("session.tool")),
                limit: u32::MAX,
                ..Filter::default()
            })
            .unwrap()
            .iter()
            .map(|event| event.id)
            .collect();
        let ahead = log.path.with_extension("db-wal");
        let size = || std::fs::metadata(&log.path).unwrap().len();
        let whole = log.raw();
        whole
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let before = size();

        logdb::remove(&log.path, &events).unwrap();

        for file in [&log.path, &ahead] {
            let held = std::fs::read(file).unwrap();
            assert!(
                !held.windows(word.len()).any(|part| part == word.as_bytes()),
                "{}",
                file.display()
            );
        }
        assert!(size() * 2 < before, "{} is not less than {before}", size());
        tracing::info!("written.after");
    });
    assert_eq!(
        log.strings("SELECT name FROM event ORDER BY id"),
        ["unit.added", "written.after"]
    );
}

#[test]
fn a_reader_that_keeps_the_write_ahead_file_makes_a_removal_say_so_and_the_next_one_finishes() {
    let log = Log::new();
    log.record("words", || {
        tracing::info!(input = "xylophone", "session.tool");
    });
    let reader = log.raw();
    reader.execute_batch("BEGIN").unwrap();
    let id: i64 = reader
        .query_row("SELECT id FROM event", [], |row| row.get(0))
        .unwrap();
    let kept_from_ending = os::busy_for_at_most(std::time::Duration::from_millis(50), || {
        logdb::remove(&log.path, &[id])
    });
    assert!(
        matches!(kept_from_ending, Err(logdb::Error::StillRead)),
        "{kept_from_ending:?}"
    );
    reader.execute_batch("COMMIT").unwrap();
    logdb::remove(&log.path, &[]).unwrap();
    let held = std::fs::read(&log.path).unwrap();
    assert!(!held.windows(9).any(|part| part == b"xylophone"));
}

#[test]
fn a_cut_field_leaves_nothing_in_the_files_and_the_rest_of_its_event_stays() {
    let log = Log::new();
    let word = "xylophone";
    record(&log.path, "open", || {
        log.record("words", || {
            let span = tracing::info_span!("start_job", unit = 7, job_name = word.repeat(3_000));
            span.in_scope(|| {
                tracing::info!(id = 3, argv = word.repeat(3_000), "job.launched");
            });
            tracing::info!(id = 4, argv = "make", "job.launched");
        });
        logdb::cut(
            &log.path,
            &[
                (Row::Event(1), &["argv", "never_there"]),
                (Row::Span(1), &["job_name"]),
            ],
        )
        .unwrap();
        for file in [&log.path, &log.path.with_extension("db-wal")] {
            let held = std::fs::read(file).unwrap();
            assert!(
                !held.windows(word.len()).any(|part| part == word.as_bytes()),
                "{}",
                file.display()
            );
        }
    });
    assert_eq!(
        log.strings("SELECT fields FROM event ORDER BY id"),
        [r#"{"id":3}"#, r#"{"id":4,"argv":"make"}"#]
    );
    assert_eq!(
        log.strings("SELECT fields FROM span ORDER BY id"),
        [r#"{"unit":7}"#]
    );
}
