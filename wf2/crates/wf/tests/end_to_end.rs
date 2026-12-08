#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_wf"))
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    output
}

fn wf_json(state_dir: &Path, args: &[&str]) -> Value {
    let mut with_json = vec!["--json"];
    with_json.extend_from_slice(args);
    serde_json::from_slice(&wf(state_dir, &with_json).stdout).unwrap()
}

fn log_lines(state_dir: &Path) -> Vec<Value> {
    std::fs::read_dir(state_dir.join("log"))
        .unwrap()
        .flat_map(|entry| {
            std::fs::read_to_string(entry.unwrap().path())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<Value>>()
        })
        .collect()
}

#[test]
fn add_claim_finish_list_and_the_log_agree() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["add", "first", "--body", "the first body"]);
    wf(state_dir, &["add", "second"]);

    let claim = wf_json(state_dir, &["claim", "--holder", "lane-1"]);
    assert_eq!(claim["task"]["id"], 1);
    let attempt = claim["attempt"].as_u64().unwrap().to_string();
    wf(
        state_dir,
        &["finish", "1", "--attempt", &attempt, "--note", "shipped"],
    );

    let list = wf_json(state_dir, &["list"]);
    let states: Vec<(&Value, &Value)> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|task| (&task["id"], &task["state"]))
        .collect();
    assert_eq!(
        states,
        vec![
            (&Value::from(1), &Value::from("done")),
            (&Value::from(2), &Value::from("queued")),
        ]
    );

    let events: Vec<String> = log_lines(state_dir)
        .iter()
        .filter(|line| line["fields"]["message"] == "transition" && line["fields"]["id"] == 1)
        .map(|line| line["fields"]["event"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(events, vec!["claim", "finish"]);
}

#[test]
fn park_and_unpark_through_the_binary() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["add", "later"]);
    wf(state_dir, &["add", "now"]);
    let parked = wf_json(state_dir, &["park", "1", "--note", "after the release"]);
    assert_eq!(parked["state"], "parked");
    let parked_list = wf_json(state_dir, &["list", "--state", "parked"]);
    assert_eq!(parked_list.as_array().unwrap().len(), 1);
    let claim = wf_json(state_dir, &["claim", "--holder", "lane"]);
    assert_eq!(claim["task"]["id"], 2);
    let unparked = wf_json(state_dir, &["unpark", "1"]);
    assert_eq!(unparked["state"], "queued");
    let claim = wf_json(state_dir, &["claim", "--holder", "lane"]);
    assert_eq!(claim["task"]["id"], 1);
    let shown = wf_json(state_dir, &["show", "1"]);
    let events: Vec<&str> = shown["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|transition| transition["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, vec!["park", "unpark", "claim"]);
}

#[test]
fn claim_with_nothing_queued_waits_and_exits_zero() {
    let temp = tempfile::tempdir().unwrap();
    let human = wf(temp.path(), &["claim", "--holder", "lane"]);
    assert_eq!(String::from_utf8(human.stdout).unwrap(), "nothing queued\n");
    let json = wf_json(temp.path(), &["claim", "--holder", "lane"]);
    assert_eq!(json, serde_json::json!({"wait": "empty"}));
}

#[test]
fn a_stale_finish_fails_with_the_reason_on_stderr() {
    let temp = tempfile::tempdir().unwrap();
    wf(temp.path(), &["add", "one"]);
    let output = Command::new(env!("CARGO_BIN_EXE_wf"))
        .args(["finish", "1", "--attempt", "1"])
        .env("WF_STATE_DIR", temp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("task 1: attempt 1 no longer holds it (now at attempt 0, queued)"),
        "{stderr}"
    );
    let end = log_lines(temp.path())
        .into_iter()
        .rfind(|line| line["fields"]["message"] == "cmd.end")
        .unwrap();
    assert_eq!(end["fields"]["ok"], false);
    assert!(
        end["fields"]["error"]
            .as_str()
            .unwrap()
            .contains("no longer holds it")
    );
}
