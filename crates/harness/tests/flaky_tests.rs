#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use store::Store;
use tracker::{Cursor, NewsKind, Tracker};

#[expect(
    clippy::disallowed_methods,
    reason = "the binary reads the wall clock, so the test dates its rows by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

fn store(state_dir: &Path) -> Store {
    Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap()
}

fn gate_ran(state_dir: &Path, tag: &str, command: &str, code: i32, output: Option<&str>) -> i64 {
    let store = store(state_dir);
    let path = state_dir.join(format!("{tag}.out"));
    if let Some(output) = output {
        std::fs::write(&path, output).unwrap();
    }
    let command: Vec<&str> = command.split_whitespace().collect();
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO job (name, tag, state, spec, launched_at, ended_at, ending)
         VALUES (?1, ?1, 'exited', ?2, 0, ?3, ?4)",
        rusqlite::params![
            tag,
            json!({ "command": command, "output": path }).to_string(),
            now().as_millisecond(),
            json!({ "how": "exited", "code": code }).to_string()
        ],
    )
    .unwrap();
    sql.last_insert_rowid()
}

fn wfactory(state_dir: &Path, args: &[&str]) -> Vec<u8> {
    let ran = support::wfactory(state_dir)
        .args(args)
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    ran.stdout
}

fn reads_new_outputs(state_dir: &Path) {
    wfactory(state_dir, &["schedule", "run", "flaky-tests"]);
}

fn logged(state_dir: &Path) -> Vec<Value> {
    logdb::Reader::open(&wf::log_path(state_dir), None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some(String::from("test.flaky")),
            limit: 100,
            ..logdb::Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|event| event.fields)
        .collect()
}

fn told(state_dir: &Path) -> Vec<(Option<String>, Option<i64>, Option<i64>)> {
    let settled = now() + SignedDuration::from_mins(1);
    tracker::news(store(state_dir).sql().unwrap(), Cursor::START, settled, "")
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::FlakyTest)
        .map(|item| {
            (
                item.test,
                item.unit.map(|unit| unit.0),
                item.job.map(|job| job.0),
            )
        })
        .collect()
}

#[test]
fn each_passing_gate_is_read_once_across_processes_and_a_failing_one_never() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let unit = Tracker::new(&mut store(state_dir))
        .add("race", "", "issue", now())
        .unwrap()
        .0;
    let races = Some("xtask check: tests\nflaky test: tests::races\nall passed\n");
    let gate = "cargo xtask check";
    let first = gate_ran(state_dir, &format!("t{unit}.a1.s4"), gate, 0, races);
    gate_ran(state_dir, &format!("t{unit}.a1.s5"), gate, 1, races);
    gate_ran(state_dir, &format!("t{unit}.a1.s6"), gate, 0, None);
    gate_ran(state_dir, "o1.j0.r1.l1", "cargo test", 0, races);
    reads_new_outputs(state_dir);
    let event = |event: &Value| {
        (
            event["test"].as_str().map(String::from),
            event["unit"].as_i64(),
            event["job"].as_i64(),
        )
    };
    let once = (Some(String::from("tests::races")), Some(unit), Some(first));
    let events: Vec<_> = logged(state_dir).iter().map(event).collect();
    assert_eq!(events, std::slice::from_ref(&once));
    assert_eq!(told(state_dir), std::slice::from_ref(&once));

    reads_new_outputs(state_dir);
    assert_eq!(logged(state_dir).len(), 1, "read again after a restart");

    let session = gate_ran(state_dir, &format!("t{unit}.a1.e9.c0.r1"), gate, 0, races);
    let stack = gate_ran(
        state_dir,
        "stack-lander:run1:abc:1",
        "cargo --locked xtask check",
        0,
        races,
    );
    reads_new_outputs(state_dir);
    let events: Vec<_> = logged(state_dir).iter().map(event).collect();
    assert_eq!(
        events[1..],
        [
            (once.0.clone(), Some(unit), Some(session)),
            (once.0.clone(), None, Some(stack))
        ]
    );
    assert_eq!(told(state_dir), [once]);
    let listed: Value =
        serde_json::from_slice(&wfactory(state_dir, &["--json", "flaky-tests"])).unwrap();
    assert_eq!(listed[0]["test"], "tests::races");
    assert_eq!(listed[0]["times"], 3);
    assert_eq!(listed[0]["last_job"], stack);
    assert!(listed[0]["last_at"].is_string() && listed.as_array().unwrap().len() == 1);
    let table = String::from_utf8(wfactory(state_dir, &["flaky-tests"])).unwrap();
    assert!(table.contains("tests::races"), "{table}");
}
