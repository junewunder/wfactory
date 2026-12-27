#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::Value;
use test_services::command_in_world;

const SOURCE: &str = include_str!("../src/main.rs");

fn describe(group: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let output = command_in_world(env!("CARGO_BIN_EXE_tool-factory"), dir.path())
        .args(["describe", group, "--json"])
        .current_dir(dir.path())
        .env_remove("WF_STATE_DIR")
        .env_remove("TOOL_NO_DESCRIPTION")
        .env("TOOL_FACTORY_PROVES_NEW_TESTS", "1")
        .env("TOOL_FACTORY_BUILDS_ITSELF", "1")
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
    assert_eq!(checks.len(), calls_in_the_source("operator_check"));
    assert_eq!(checks[0]["check"], "has_notes");
    assert_eq!(checks[0]["time_limit"], "1m");
    let with_target: Vec<&Value> = checks
        .iter()
        .filter(|check| !check["new_tests_target"].is_null())
        .collect();
    assert_eq!(with_target.len(), 1);
    assert_eq!(with_target[0]["check"], "run_tests");
    assert_eq!(
        with_target[0]["new_tests_target"],
        "the script that runs the tests"
    );

    let jobs = describe("jobs")["jobs"].take();
    let jobs = jobs.as_array().unwrap();
    assert_eq!(
        jobs.len(),
        calls_in_the_source("operator_job") + calls_in_the_source("job_target") - with_target.len()
    );
    assert_eq!(jobs[0]["command"], "sh -c 'wc -l < notes.txt'");
    assert_eq!(jobs[3]["target"], "a file in the work tree");

    let tools = describe("tools")["tools"]["list"].take();
    let new_tests = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["tool"] == "new_tests")
        .unwrap();
    assert_eq!(new_tests["chosen_by"], "wf");
    assert_eq!(new_tests["owners_sessions"], true);
    assert_eq!(new_tests["lanes_sessions"], true);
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
