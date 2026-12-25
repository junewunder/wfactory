#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use store::Store;
use tracker::{Cursor, NewsKind};

const OVER: &str = "xtask check: tests\nover its budget at the base: a/tests/a.rs: took 90.0s of processor time at c0, 10.0s more than the 80.0s a check lets it take\n";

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

fn check_ran(state_dir: &Path, name: &str, command: &str, code: i32) {
    let path = state_dir.join(format!("{name}.out"));
    std::fs::write(&path, OVER).unwrap();
    let command: Vec<&str> = command.split_whitespace().collect();
    store(state_dir)
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO job (name, state, spec, launched_at, ended_at, ending)
             VALUES (?1, 'exited', ?2, 0, ?3, ?4)",
            rusqlite::params![
                name,
                json!({ "command": command, "output": path }).to_string(),
                now().as_millisecond(),
                json!({ "how": "exited", "code": code }).to_string()
            ],
        )
        .unwrap();
}

fn reads_new_outputs(state_dir: &Path) {
    let ran = support::wfactory(state_dir)
        .args(["schedule", "run", "branch-over-budget"])
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
}

fn told(state_dir: &Path) -> Vec<(String, Option<Vec<String>>)> {
    let settled = now() + SignedDuration::from_mins(1);
    tracker::news(store(state_dir).sql().unwrap(), Cursor::START, settled, "")
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::BranchOverBudget)
        .map(|item| (item.says, item.files))
        .collect()
}

#[test]
fn the_checks_of_several_units_tell_of_a_branch_over_a_budget_once() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    check_ran(state_dir, "elsewhere", "cargo test", 0);
    reads_new_outputs(state_dir);
    assert_eq!(told(state_dir), []);

    check_ran(state_dir, "chosen", "cargo xtask test -p a --test a", 1);
    check_ran(state_dir, "whole", "cargo xtask check", 0);
    reads_new_outputs(state_dir);
    check_ran(state_dir, "later", "cargo xtask test -p a --lib", 0);
    reads_new_outputs(state_dir);
    let told = told(state_dir);
    let [(says, files)] = told.as_slice() else {
        panic!("{told:?}")
    };
    assert_eq!(files.as_deref(), Some(&[String::from("a/tests/a.rs")][..]));
    assert!(says.contains("10.0s more than the 80.0s"), "{says}");
}
