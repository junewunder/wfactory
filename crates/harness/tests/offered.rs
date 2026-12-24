#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use support::{in_the_shell_of, logged, told};
use wf::{Value, json};

const TYPED: &str = "cargo test -p lane --test pull_request_lands";
const STEP: [&str; 3] = ["1", "2", "7"];
const SKIPS_THE_HOOKS: &str = "cd a && git push --no-verify";

fn job(name: &str, command: &str) -> Value {
    let command: Vec<&str> = command.split(' ').collect();
    json!({"name": name, "command": command, "time_limit": "PT30M", "memory_max": null})
}

fn state_with_a_session_offered(jobs: &[Value]) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "Fix the login", "", "issue").unwrap();
    let ask = json!({
        "prompt": "Fix it.",
        "time_limit": "PT1H",
        "memory_max": null,
        "may_run": [],
        "may_start": jobs,
    });
    support::session_began(state.path(), 7, 1, &ask);
    state
}

fn typed(command: &str) -> Value {
    json!({
        "session_id": "s1",
        "cwd": "/work",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": "Run the tests"},
    })
}

fn hooks_before_a_shell_call() -> Vec<String> {
    let settings = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/settings.json");
    let settings: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    settings["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .inspect(|group| assert!(group["matcher"].is_null(), "{group}"))
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .map(|hook| hook["command"].as_str().unwrap().to_owned())
        .collect()
}

fn answers(state: &Path, step: Option<[&str; 3]>, input: &Value) -> Vec<Value> {
    hooks_before_a_shell_call()
        .iter()
        .map(|hook| told(in_the_shell_of(state, step, hook), input))
        .inspect(|output| {
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert!(output.stderr.is_empty(), "{output:?}");
        })
        .filter(|output| !output.stdout.is_empty())
        .map(|output| serde_json::from_slice(&output.stdout).unwrap())
        .collect()
}

fn refused(state: &Path, step: [&str; 3], command: &str) -> String {
    let answers = answers(state, Some(step), &typed(command));
    let [answer] = answers.as_slice() else {
        panic!("not one answer to {command:?}: {answers:#?}");
    };
    let answer = &answer["hookSpecificOutput"];
    assert_eq!(answer["permissionDecision"], "deny", "{answer}");
    answer["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn passes(state: &Path, step: Option<[&str; 3]>, input: &Value) {
    assert_eq!(answers(state, step, input), [Value::Null; 0], "{input}");
}

fn fired(state: &Path) -> Vec<Value> {
    logged(state, "guard.fired")
}

#[test]
fn a_command_an_offered_job_runs_is_refused_once_naming_the_job_and_logged_once() {
    for (offered, name) in [
        (job("pull_request", TYPED), "pull_request"),
        (job("test", "cargo test"), "test"),
    ] {
        let state = state_with_a_session_offered(&[offered]);
        let spelled = [TYPED, " cargo  test -p lane   --test pull_request_lands "];
        for command in spelled {
            let said = refused(state.path(), STEP, command);
            assert!(
                said.contains("start_job")
                    && said.contains(&format!("name {name}"))
                    && said.contains("pull_request"),
                "{said}"
            );
            assert_eq!(said.lines().count(), 1, "{said}");
        }
        passes(
            state.path(),
            Some(STEP),
            &typed(&format!("{TYPED} one_test")),
        );
        let logged = fired(state.path());
        assert_eq!(logged.len(), spelled.len(), "{logged:?}");
        for (logged, command) in logged.iter().zip(spelled) {
            let instead = logged["instead"].as_str().unwrap();
            assert!(
                instead.contains("start_job") && instead.contains(&format!("name {name}")),
                "{instead}"
            );
            let mut logged = logged.clone();
            logged.as_object_mut().unwrap().remove("instead");
            assert_eq!(
                logged,
                json!({
                    "guard": "offered",
                    "answer": "refuse",
                    "session": "s1",
                    "unit": 1,
                    "attempt": 2,
                    "effect": 7,
                    "call": command,
                })
            );
        }
    }
}

#[test]
fn what_the_session_was_not_offered_passes() {
    let state = state_with_a_session_offered(&[job("build", "cargo build")]);
    passes(state.path(), Some(STEP), &typed(TYPED));
    assert!(!wf::log_path(state.path()).exists());
}

#[test]
fn unreadable_input_and_an_unknown_session_pass() {
    let state = state_with_a_session_offered(&[job("pull_request", TYPED)]);
    for input in [json!("cargo test"), json!({"tool_input": {}})] {
        passes(state.path(), Some(STEP), &input);
    }
    for step in [None, Some(["1", "2", "8"]), Some(["1", "2", "seven"])] {
        passes(state.path(), step, &typed(TYPED));
    }
}

#[test]
fn a_call_no_guard_matches_leaves_no_state_directory_in_a_lanes_session_or_another() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    for step in [Some(STEP), None] {
        for command in ["cargo fmt --all", "cargo test -p lane one_test", "ls"] {
            passes(&state, step, &typed(command));
        }
    }
    assert!(!state.exists());
}

#[test]
fn skipping_the_git_hooks_is_warned_about_in_a_lanes_session_and_in_one_someone_opened() {
    let state = state_with_a_session_offered(&[]);
    let opened = {
        let mut command = support::wfactory(state.path());
        command
            .args(["hook", "claude-code"])
            .env("WF_STATE_DIR", state.path());
        told(command, &typed(SKIPS_THE_HOOKS))
    };
    let opened: Value = serde_json::from_slice(&opened.stdout).unwrap();
    let in_a_lane = answers(state.path(), Some(STEP), &typed(SKIPS_THE_HOOKS));
    assert_eq!(in_a_lane, std::slice::from_ref(&opened));
    let answer = &opened["hookSpecificOutput"];
    assert!(answer["permissionDecision"].is_null(), "{answer}");
    let said = answer["additionalContext"].as_str().unwrap();
    assert!(said.contains("--no-verify"), "{said}");
    let units: Vec<Value> = fired(state.path())
        .into_iter()
        .inspect(|fired| assert_eq!([&fired["guard"], &fired["answer"]], ["no-verify", "warn"]))
        .map(|fired| fired["unit"].clone())
        .collect();
    assert_eq!(units, [Value::Null, json!(1)]);
}
