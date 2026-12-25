#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use rusqlite::Connection;
use serde_json::Value;
use test_services::command_in_world;

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

fn log_db(state_dir: &Path) -> Connection {
    Connection::open(state_dir.join("log.db")).unwrap()
}

fn strings(conn: &Connection, sql: &str) -> Vec<String> {
    conn.prepare(sql)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn state_dir_prints_the_resolved_dir_and_logs_its_cmd_span() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let output = command_in_world(env!("CARGO_BIN_EXE_wf"), temp.path())
        .args(["state-dir", "--state-dir"])
        .arg(&state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        state_dir.display().to_string()
    );

    let conn = log_db(&state_dir);
    let (span, invocation, fields, closed, busy): (i64, String, String, Option<i64>, Option<i64>) =
        conn.query_row(
            "SELECT id, invocation, fields, closed_at, busy_ns FROM span WHERE name = 'cmd'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(invocation.len(), 36);
    assert_eq!(fields, r#"{"command":"state-dir"}"#);
    assert!(closed.is_some());
    assert!(busy.is_some());
    let (end_span, ok): (Option<i64>, bool) = conn
        .query_row(
            "SELECT span, json_extract(fields, '$.ok') FROM event WHERE name = 'cmd.end'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((end_span, ok), (Some(span), true));
}

#[test]
fn the_guard_flushes_every_row_before_the_process_exits() {
    let temp = tempfile::tempdir().unwrap();
    assert!(
        wf(temp.path(), &["tracker", "add", "flushed"])
            .status
            .success()
    );
    let conn = log_db(temp.path());
    let commands = strings(
        &conn,
        "SELECT command || ':' || ok || ':' || (closed_at IS NOT NULL) FROM command",
    );
    assert_eq!(commands, vec!["tracker add:1:1"]);
    let names = strings(
        &conn,
        "SELECT name FROM event WHERE name <> 'build.hashed' ORDER BY id",
    );
    assert_eq!(
        names,
        vec!["factories_here.entered", "unit.added", "cmd.end"]
    );
}

fn stderr_of(state_dir: &Path, args: &[&str]) -> String {
    let output = wf(state_dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn owner_commands_print_nothing_on_stderr_and_still_log_their_events_and_v_shows_them() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    for args in [
        &["tracker", "add", "one"][..],
        &["tracker", "claim", "--holder", "lane"],
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "no paint",
        ],
        &["tracker", "requeue", "1"],
    ] {
        assert_eq!(stderr_of(state_dir, args), "", "{args:?}");
    }
    let logged = strings(
        &log_db(state_dir),
        "SELECT c.command || ':' || e.level || ':' || e.name
         FROM event e JOIN command c ON c.invocation = e.invocation
         WHERE c.command IN ('tracker add', 'tracker requeue')
           AND e.name IN ('unit.added', 'transition', 'cmd.end')
         ORDER BY e.id",
    );
    assert_eq!(
        logged,
        [
            "tracker add:INFO:unit.added",
            "tracker add:DEBUG:cmd.end",
            "tracker requeue:INFO:transition",
            "tracker requeue:DEBUG:cmd.end",
        ]
    );

    let info = stderr_of(state_dir, &["-v", "tracker", "drop", "1"]);
    assert!(
        info.contains("INFO") && info.contains("transition"),
        "{info}"
    );
    assert!(!info.contains("cmd.end"), "{info}");
    let debug = stderr_of(state_dir, &["-vv", "tracker", "list"]);
    assert!(
        debug.contains("DEBUG") && debug.contains("cmd.end"),
        "{debug}"
    );
}

#[test]
fn every_row_of_one_process_carries_its_invocation() {
    let temp = tempfile::tempdir().unwrap();
    wf(temp.path(), &["tracker", "add", "one"]);
    wf(temp.path(), &["tracker", "claim", "--holder", "lane"]);
    let conn = log_db(temp.path());
    let per_invocation = strings(
        &conn,
        "SELECT DISTINCT invocation FROM (SELECT invocation FROM span UNION ALL SELECT invocation FROM event)",
    );
    assert_eq!(per_invocation.len(), 2);
    for invocation in &per_invocation {
        assert_eq!(invocation.len(), 36, "{invocation}");
    }
    let unlabelled: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM span WHERE invocation = '')
                  + (SELECT count(*) FROM event WHERE invocation = '')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unlabelled, 0);
    let claim_rows = strings(
        &conn,
        "SELECT DISTINCT e.invocation FROM event e WHERE e.name = 'transition'",
    );
    let claim_span = strings(
        &conn,
        "SELECT invocation FROM command WHERE command = 'tracker claim'",
    );
    assert_eq!(claim_rows, claim_span);
}

#[test]
fn two_processes_at_once_both_land_all_their_rows() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    drop(store::Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap());
    std::thread::scope(|scope| {
        for lane in 0..2 {
            scope.spawn(move || {
                for n in 0..10 {
                    let output = wf(
                        state_dir,
                        &["tracker", "add", &format!("lane {lane} unit {n}")],
                    );
                    assert!(output.status.success(), "{output:?}");
                    let stderr = String::from_utf8(output.stderr).unwrap();
                    assert!(!stderr.contains("warning"), "{stderr}");
                }
            });
        }
    });
    let conn = log_db(state_dir);
    let finished: i64 = conn
        .query_row(
            "SELECT count(*) FROM command WHERE ok = 1 AND closed_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(finished, 20);
    let added: i64 = conn
        .query_row(
            "SELECT count(DISTINCT invocation) FROM event WHERE name = 'unit.added'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(added, 20);
}

#[test]
fn a_log_that_cannot_be_written_warns_once_and_the_command_still_runs() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("log.db")).unwrap();
    let output = wf(temp.path(), &["tracker", "add", "unlogged"]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.matches("warning: not logging to").count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "added unit 1: unlogged\n"
    );
}

#[test]
fn json_mode_prints_one_json_value() {
    let temp = tempfile::tempdir().unwrap();
    let output = wf(temp.path(), &["--json", "state-dir"]);
    assert!(output.status.success(), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["state_dir"], temp.path().display().to_string());
}
