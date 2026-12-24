#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{logged, told};
use tracing_subscriber::layer::SubscriberExt;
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

fn checkout() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn in_the_shell_of(state: &Path, step: Option<[&str; 3]>, command: &str) -> Command {
    support::in_the_shell_of(&checkout(), state, step, command)
}

fn typed(command: &str) -> Value {
    json!({
        "session_id": "s1",
        "cwd": checkout(),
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
fn a_cargo_that_is_slow_to_list_the_test_targets_still_leaves_the_command_refused() {
    let state = state_with_a_session_offered(&[job("test", "cargo test")]);
    let bin = state.path().join("bin");
    let path = std::env::var("PATH").unwrap();
    let listed = state.path().join("listed");
    os::write_program(
        bin.join("cargo"),
        format!(
            "#!/bin/sh\nsleep 1\n: > '{}'\nPATH='{path}' exec cargo \"$@\"\n",
            listed.display()
        ),
    )
    .unwrap();
    let hooks = hooks_before_a_shell_call();
    let [hook] = hooks.as_slice() else {
        panic!("not one hook before a shell call: {hooks:#?}");
    };
    let mut shell = in_the_shell_of(state.path(), Some(STEP), hook);
    shell.env("PATH", format!("{}:{path}", bin.display()));
    let output = told(shell, &typed(TYPED));
    let failed = || logged(state.path(), "guard.failed");
    assert!(!output.stdout.is_empty(), "{:?}", failed());
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        answer["hookSpecificOutput"]["permissionDecision"], "deny",
        "{answer}"
    );
    assert!(listed.exists(), "the slow cargo was never asked");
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
fn a_call_no_guard_matches_leaves_no_state_directory_in_a_lanes_session_and_no_log_line_in_another()
{
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    for step in [Some(STEP), None] {
        for command in ["cargo fmt --all", "cargo test -p lane one_test", "ls"] {
            passes(&state, step, &typed(command));
        }
        assert_eq!(state.exists(), step.is_none());
    }
    assert_eq!(fired(&state), [Value::Null; 0]);
    assert_eq!(logged(&state, "guard.failed"), [Value::Null; 0]);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Refused,
    RunsAndIsCounted,
    RunsUncounted,
}

const SHAPES: [(&str, Shape); 35] = [
    ("{}", Shape::Refused),
    ("{} 2>&1 | tail -20", Shape::Refused),
    ("{} > out.log 2>&1", Shape::Refused),
    ("timeout 600 {}", Shape::Refused),
    ("timeout -k 5 10m {} | tail", Shape::Refused),
    ("timeout -s KILL 600 {}", Shape::Refused),
    ("timeout --signal KILL 600 {} 2>&1 | tail", Shape::Refused),
    ("RUST_BACKTRACE=1 {}", Shape::Refused),
    ("env RUST_BACKTRACE=1 {}", Shape::Refused),
    ("cd <tree> && {}", Shape::Refused),
    ("cd <tree>/crates/lane && {}", Shape::Refused),
    ("cd crates && {}", Shape::Refused),
    ("(cd /tmp && ls); {}", Shape::Refused),
    (
        "cd <tree> && RUST_LOG=debug timeout 9m {} 2>&1 | tail -n 5",
        Shape::Refused,
    ),
    ("{}; echo $?", Shape::Refused),
    ("{} && git status", Shape::Refused),
    ("cargo fmt --all && {}", Shape::Refused),
    ("if ! {}; then echo failed; fi", Shape::Refused),
    ("said=$({} 2>&1); echo \"$said\"", Shape::Refused),
    ("bash -c '{} | tail'", Shape::Refused),
    ("{} one_test", Shape::RunsAndIsCounted),
    ("{} -- one_test 2>&1 | tail", Shape::RunsAndIsCounted),
    ("timeout 600 {} one_test", Shape::RunsAndIsCounted),
    ("{} | grep 'left open", Shape::RunsAndIsCounted),
    ("git commit -m 'Run {}'", Shape::RunsUncounted),
    ("git commit -m \"Run it\n\n{}\n\"", Shape::RunsUncounted),
    (
        "git commit -F - <<'EOF'\nRun it\n\n{}\nEOF",
        Shape::RunsUncounted,
    ),
    ("grep -rn '{}' docs", Shape::RunsUncounted),
    ("rg \"; {}\" docs | head", Shape::RunsUncounted),
    ("cd /tmp && {}", Shape::RunsUncounted),
    ("cd <tree>/.. && {}", Shape::RunsUncounted),
    ("cd \"$(mktemp -d)\" && {}", Shape::RunsUncounted),
    ("env -C /tmp {}", Shape::RunsUncounted),
    ("ssh host {}", Shape::RunsUncounted),
    ("ssh host 'cd /w && {}'", Shape::RunsUncounted),
];

fn counted_by_friction(state: &Path, command: &str) -> bool {
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    let transcript = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": command}}
    ]}});
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        lane::log_session_ended(&lane::SessionEnded {
            unit: tracker::UnitId(1),
            attempt: 2,
            effect: 7,
            job: jobs::JobId(7),
            workspace: &checkout(),
            submit_command: &[],
            said: &lane::Said::Silent,
            transcript: &lane::parse_stream_json(&transcript.to_string()),
        });
    });
    drop(guard);
    let calls = mining::StateLog::open(state)
        .unwrap()
        .calls(None, &[])
        .unwrap();
    let found = mining::friction(&calls);
    assert_eq!(found.coverage.sessions_judged, 1, "{found:#?}");
    found
        .offered_commands
        .iter()
        .any(|used| used.shell_calls > 0)
}

#[test]
fn each_shape_a_command_is_refused_in_is_counted_by_friction_too() {
    let tree = checkout().display().to_string();
    for (shape, wanted) in SHAPES {
        let command = shape.replace("{}", TYPED).replace("<tree>", &tree);
        let state = state_with_a_session_offered(&[job("test", "cargo test")]);
        if wanted == Shape::Refused {
            let said = refused(state.path(), STEP, &command);
            assert!(
                said.contains("with name test and target -p lane --test pull_request_lands,"),
                "{command}: {said}"
            );
        } else {
            passes(state.path(), Some(STEP), &typed(&command));
        }
        assert_eq!(
            counted_by_friction(state.path(), &command),
            wanted != Shape::RunsUncounted,
            "{command}"
        );
        assert_eq!(logged(state.path(), "guard.failed"), [Value::Null; 0]);
    }
}
