#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Output;

use support::hooked;
use wf::{Value, json};

const TYPED: &str = "cargo test -p lane --test pull_request_lands";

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

const SESSION: &str = "of-a-lane";

fn typed(command: &str) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "session_id": SESSION,
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": "Run the tests"},
    })
}

fn passes(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

fn refusals(state: &Path) -> Vec<Value> {
    support::logged(state, "shell.refused")
}

#[test]
fn a_command_an_offered_job_runs_is_refused_naming_the_job_and_logged() {
    for (offered, name) in [
        (job("pull_request", TYPED), "pull_request"),
        (job("test", "cargo test"), "test"),
    ] {
        let state = state_with_a_session_offered(&[offered]);
        for command in [TYPED, " cargo  test -p lane   --test pull_request_lands "] {
            let refused = hooked(state.path(), Some("7"), &typed(command));
            assert_eq!(refused.status.code(), Some(2), "{refused:?}");
            let said = String::from_utf8(refused.stderr).unwrap();
            assert!(
                said.contains("start_job")
                    && said.contains(&format!("name {name}"))
                    && said.contains("pull_request"),
                "{said}"
            );
            assert_eq!(said.lines().count(), 1, "{said}");
        }
        passes(&hooked(
            state.path(),
            Some("7"),
            &typed(&format!("{TYPED} one_test")),
        ));
        let logged = refusals(state.path());
        assert_eq!(logged.len(), 2, "{logged:?}");
        assert_eq!(
            [
                &logged[0]["unit"],
                &logged[0]["attempt"],
                &logged[0]["effect"],
                &logged[0]["session"],
                &logged[0]["tool"],
                &logged[0]["run"],
                &logged[0]["command"],
            ],
            [
                &json!(1),
                &json!(2),
                &json!(7),
                &json!(SESSION),
                &json!("start_job"),
                &json!(name),
                &json!(TYPED),
            ]
        );
    }
}

#[test]
fn a_command_is_refused_also_when_the_hook_names_no_session() {
    let state = state_with_a_session_offered(&[job("pull_request", TYPED)]);
    let mut input = typed(TYPED);
    input.as_object_mut().unwrap().remove("session_id");
    let refused = hooked(state.path(), Some("7"), &input);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(refusals(state.path())[0]["session"], json!(null));
}

#[test]
fn what_the_session_was_not_offered_passes() {
    let state = state_with_a_session_offered(&[job("build", "cargo build")]);
    passes(&hooked(state.path(), Some("7"), &typed(TYPED)));
    assert!(refusals(state.path()).is_empty());
}

#[test]
fn unreadable_input_and_an_unknown_session_pass() {
    let state = state_with_a_session_offered(&[job("pull_request", TYPED)]);
    for input in [json!("cargo test"), json!({"tool_input": {}})] {
        passes(&hooked(state.path(), Some("7"), &input));
    }
    for effect in [None, Some("8"), Some("seven")] {
        passes(&hooked(state.path(), effect, &typed(TYPED)));
    }
}

#[test]
fn the_command_is_left_out_of_help() {
    let dir = tempfile::tempdir().unwrap();
    let help = support::succeeds({
        let mut command = support::wfactory(dir.path());
        command.arg("--help");
        command
    });
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("friction") && !help.contains("refuse-offered"));
}
