#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use test_services::command_in_world;
use tracker::Tracker;

#[expect(
    clippy::disallowed_methods,
    reason = "the binary stamps what it records with the wall clock, so the test stamps its rows on it too"
)]
fn wall_clock() -> Timestamp {
    Timestamp::now()
}

fn submit(state_dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir);
    command
        .arg("submit")
        .args(args)
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env("WF_STATE_DIR", state_dir);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn a_session_submits_through_the_binary_and_without_its_env_is_told_why_not() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.db");
    let mut store = Store::open(&db, uuid::Uuid::from_u128(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("fix it", "", "unit", wall_clock()).unwrap();
    tracker
        .claim("lane", SignedDuration::from_hours(1), wall_clock())
        .unwrap()
        .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'session', '{}', 0)",
        [],
    )
    .unwrap();
    let env = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
    let done = submit(
        temp.path(),
        &env,
        &["--outcome", "hands-back", "--report", "the network is down"],
    );
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        String::from_utf8(done.stdout).unwrap(),
        "recorded hands_back for unit 1 at attempt 1: the session is over, so stop now\n"
    );
    let row: (String, String) = conn
        .query_row("SELECT outcome, report FROM submission", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(
        row,
        (
            String::from("hands_back"),
            String::from("the network is down")
        )
    );

    let stale = submit(
        temp.path(),
        &[("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "1")],
        &["--outcome", "done", "--report", "x"],
    );
    assert_eq!(stale.status.code(), Some(1));
    assert!(
        String::from_utf8(stale.stderr)
            .unwrap()
            .contains("this session's unit has moved on: nothing was recorded")
    );

    let bare = submit(temp.path(), &[], &["--outcome", "done", "--report", "x"]);
    assert_eq!(bare.status.code(), Some(1));
    let stderr = String::from_utf8(bare.stderr).unwrap();
    assert!(
        stderr.contains("submit is run by a session the harness started"),
        "{stderr}"
    );
}

#[test]
fn a_review_submits_pass_or_fix_through_the_binary_and_is_refused_a_sessions_outcome() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.db");
    let mut store = Store::open(&db, uuid::Uuid::from_u128(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("fix it", "", "unit", wall_clock()).unwrap();
    tracker
        .claim("lane", SignedDuration::from_hours(1), wall_clock())
        .unwrap()
        .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'review', '{}', 0)",
        [],
    )
    .unwrap();
    let env = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
    let done = submit(temp.path(), &env, &["--outcome", "done", "--report", "x"]);
    assert_eq!(done.status.code(), Some(1));
    let stderr = String::from_utf8(done.stderr).unwrap();
    assert!(
        stderr.contains("done is not how a review ends: submit one of pass or fix"),
        "{stderr}"
    );
    let fix = submit(
        temp.path(),
        &env,
        &["--outcome", "fix", "--report", "the greeting is wrong"],
    );
    let stderr = String::from_utf8(fix.stderr).unwrap();
    assert!(
        stderr.contains("give each as --finding \"KIND: TEXT\""),
        "{stderr}"
    );
    let fix = submit(
        temp.path(),
        &env,
        &[
            "--outcome",
            "fix",
            "--finding",
            "still_open: the greeting is wrong",
            "--finding",
            "further: it is late",
        ],
    );
    assert!(fix.status.success(), "{fix:?}");
    let row: (String, String, String) = conn
        .query_row(
            "SELECT outcome, report, findings FROM submission",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let findings: Vec<lane::Finding> = serde_json::from_str(&row.2).unwrap();
    let kinds: Vec<_> = findings
        .iter()
        .map(|one| (one.kind.name(), one.asked_before))
        .collect();
    assert_eq!(kinds, [("new", true), ("further", false)]);
    assert_eq!(
        (row.0.as_str(), row.1.as_str()),
        ("fix", "1. the greeting is wrong\n\n2. it is late")
    );
}

#[test]
fn a_session_that_submits_through_the_binary_is_asked_once_for_the_call_its_factory_wants() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("state.db");
    let mut store = Store::open(&db, uuid::Uuid::from_u128(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("fix it", "", "unit", wall_clock()).unwrap();
    tracker
        .claim("lane", SignedDuration::from_hours(1), wall_clock())
        .unwrap()
        .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'session', '{\"asks_once_for\":[\"tell_owner\"]}', 0)",
            [],
        )
        .unwrap();
    let env = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
    let done = ["--outcome", "done", "--report", "x"];
    let asked = submit(temp.path(), &env, &done);
    assert_eq!(asked.status.code(), Some(1));
    let stderr = String::from_utf8(asked.stderr).unwrap();
    assert!(
        stderr.contains("has not called tell_owner") && stderr.contains("submit done again"),
        "{stderr}"
    );
    let again = submit(temp.path(), &env, &done);
    assert!(again.status.success(), "{again:?}");
}
