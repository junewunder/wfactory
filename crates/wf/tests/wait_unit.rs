#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use test_services::command_in_world;

const DONE: i32 = 0;
const NEEDS_SOMEBODY: i32 = 6;
const TIME_OVER: i32 = 7;

fn command(state_dir: &Path, args: &[&str]) -> Command {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir);
    command.args(args).env("WF_STATE_DIR", state_dir);
    command
}

fn ended(state_dir: &Path, args: &[&str]) -> (i32, String) {
    let output = command(state_dir, args).output().unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

fn wf(state_dir: &Path, args: &[&str]) {
    let (code, said) = ended(state_dir, args);
    assert_eq!(code, 0, "wf {args:?}: {said}");
}

fn claimed(state_dir: &Path, title: &str) {
    wf(state_dir, &["tracker", "add", title]);
    wf(state_dir, &["tracker", "claim", "--holder", "lane"]);
}

fn escalate(state_dir: &Path, id: &str) {
    let why = ["--attempt", "1", "--reason", "no paint"];
    wf(
        state_dir,
        &[&["tracker", "escalate", id], &why[..]].concat(),
    );
}

#[test]
fn a_unit_that_becomes_stuck_ends_a_wait_under_way_with_the_reason_and_the_second_exit_code() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    claimed(state, "Paint");
    let mut waits = command(state, &["tracker", "wait", "1", "--for", "20s"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut at_the_start = String::new();
    BufReader::new(waits.stderr.take().unwrap())
        .read_line(&mut at_the_start)
        .unwrap();
    assert!(
        at_the_start.contains("no run is open, so nothing will move unit 1 "),
        "{at_the_start}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(waits.try_wait().unwrap().is_none(), "it still waits");
    escalate(state, "1");
    let code = waits.wait().unwrap().code();
    let mut said = String::new();
    waits
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert_eq!(said, "unit 1 \"Paint\": stuck: no paint\n");
    assert_eq!(code, Some(NEEDS_SOMEBODY));
}

#[test]
fn the_exit_code_tells_done_needs_somebody_time_over_and_a_refusal_apart() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    claimed(state, "Paint");
    claimed(state, "Fold");
    let wait = |args: &[&str]| ended(state, &[&["--json", "tracker", "wait"], args].concat());
    let (code, said) = wait(&["1", "2", "--for", "10ms"]);
    assert_eq!(code, TIME_OVER, "{said}");
    let shown: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(shown["ended"], "time_over");
    assert_eq!(shown["units"][1]["stands"], "going");

    wf(state, &["tracker", "finish", "1", "--attempt", "1"]);
    assert_eq!(wait(&["1", "2", "--for", "10s"]).0, DONE);
    assert_eq!(wait(&["1", "2", "--all", "--for", "10ms"]).0, TIME_OVER);
    escalate(state, "2");
    let (code, said) = wait(&["1", "2", "--all", "--for", "10s"]);
    assert_eq!(code, NEEDS_SOMEBODY);
    let shown: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(shown["units"][0]["stands"], "done");
    assert_eq!(shown["units"][1]["state"], "stuck");
    assert_eq!(shown["units"][1]["note"], "no paint");
    assert_eq!(wait(&["9", "--for", "10s"]).0, 1);
}
