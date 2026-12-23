#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use serde_json::Value;

const SOURCE: &str = include_str!("../src/main.rs");

fn describe(group: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tool-factory"))
        .args(["describe", group, "--json"])
        .current_dir(dir.path())
        .env_remove("WF_STATE_DIR")
        .env_remove("TOOL_NO_DESCRIPTION")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn calls_in_the_source(method: &str) -> usize {
    SOURCE.matches(&format!(".{method}(")).count()
}

#[test]
fn describe_lists_each_job_check_and_tool_of_a_factory_that_offers_them() {
    let checks = describe("checks")["checks"].take();
    let checks = checks.as_array().unwrap();
    assert_eq!(checks.len(), calls_in_the_source("owner_check"));
    assert_eq!(checks[0]["check"], "has_notes");
    assert_eq!(checks[0]["time_limit"], "1m");

    let jobs = describe("jobs")["jobs"].take();
    let jobs = jobs.as_array().unwrap();
    assert_eq!(
        jobs.len(),
        calls_in_the_source("owner_job") + calls_in_the_source("job_target")
    );
    assert_eq!(jobs[0]["command"], "sh -c 'wc -l < notes.txt'");
    assert_eq!(jobs[3]["target"], "a file in the work tree");

    let tools = describe("tools")["tools"]["list"].take();
    let own: Vec<&Value> = tools
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| tool["chosen_by"] == "factory")
        .collect();
    let described_alone = 1;
    assert_eq!(own.len() + described_alone, calls_in_the_source("tool"));
    assert_eq!(own[1]["tool"], "count_words");
    assert_eq!(
        own[1]["says"],
        "Count the words of one file in this checkout"
    );
}
