#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn log_lines(state_dir: &Path) -> Vec<Value> {
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(state_dir.join("log")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            name.starts_with("wf.") && name.ends_with(".jsonl"),
            "unexpected log file {name}"
        );
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            lines.push(serde_json::from_str(line).unwrap());
        }
    }
    lines
}

#[test]
fn state_dir_prints_the_resolved_dir_and_logs_its_cmd_span() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let output = Command::new(env!("CARGO_BIN_EXE_wf"))
        .args(["state-dir", "--state-dir"])
        .arg(&state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        state_dir.display().to_string()
    );

    let lines = log_lines(&state_dir);
    let end = lines
        .iter()
        .find(|line| line["fields"]["message"] == "cmd.end")
        .unwrap();
    assert_eq!(end["fields"]["ok"], true);
    let cmd = end["spans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|span| span["name"] == "cmd")
        .unwrap();
    assert_eq!(cmd["command"], "state-dir");
    assert_eq!(cmd["invocation"].as_str().unwrap().len(), 36);
    let closed = lines
        .iter()
        .find(|line| line["fields"]["message"] == "close")
        .unwrap();
    assert!(closed["fields"]["time.busy"].is_string(), "{closed}");
}

#[test]
fn json_mode_prints_one_json_value() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wf"))
        .args(["--json", "state-dir"])
        .env("WF_STATE_DIR", temp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["state_dir"], temp.path().display().to_string());
}
