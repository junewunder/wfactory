#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn command(&self, state_dir: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", state_dir)
            .env("HOOK_HANDLERS", "1")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self) -> Command {
        self.command(&self.state_dir(), &["hook", "claude-code"])
    }
}

fn answer(mut command: Command, input: &str) -> Output {
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    output
}

fn told(command: Command, input: &Value) -> Value {
    let output = answer(command, &input.to_string());
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

fn at(event: &str, fields: Value) -> Value {
    let mut input = json!({"session_id": "s1", "cwd": "/repo", "hook_event_name": event});
    input
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    input
}

fn before(command: &str) -> Value {
    at(
        "PreToolUse",
        json!({"tool_name": "Bash", "tool_input": {"command": command}}),
    )
}

fn stop(held_before: bool) -> Value {
    at("Stop", json!({"stop_hook_active": held_before}))
}

#[test]
fn with_no_handler_every_moment_is_quiet_and_quick_and_a_lanes_leaves_no_state_directory() {
    let world = World::new();
    let start = at("SessionStart", json!({"source": "startup"}));
    let unhandled = |in_a_lane: bool, input: &Value| {
        let mut hook = world.hook();
        hook.env_remove("HOOK_HANDLERS");
        if in_a_lane {
            hook.env("WF_UNIT", "7");
        }
        let output = answer(hook, &input.to_string());
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    };
    unhandled(true, &start);
    assert_eq!(std::fs::read_dir(world.dir.path()).unwrap().count(), 0);
    for input in [
        start,
        at("UserPromptSubmit", json!({"prompt": "hello"})),
        before("true"),
        at(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {}}),
        ),
        stop(false),
    ] {
        let mut quickest = Duration::MAX;
        for _ in 0..40 {
            #[expect(
                clippy::disallowed_methods,
                reason = "the test measures how long the command takes"
            )]
            let began = Instant::now();
            unhandled(false, &input);
            quickest = quickest.min(began.elapsed());
            if quickest <= Duration::from_millis(50) {
                break;
            }
        }
        assert!(
            quickest <= Duration::from_millis(50),
            "{input} took {quickest:?} at best"
        );
    }
}

#[test]
fn every_handler_is_heard_in_order_though_one_fails_and_the_log_names_it() {
    let world = World::new();
    let mut hook = world.hook();
    hook.env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "2")
        .env("WF_EFFECT", "9");
    assert_eq!(
        told(hook, &before("forbidden")),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit Some(7)\n\ncounts 0 units",
                "permissionDecision": "deny",
                "permissionDecisionReason": "Bash may not run that",
            }
        })
    );
    let log = world.command(&world.state_dir(), &["log", "--unit", "7", "--json"]);
    let log = String::from_utf8(answer(log, "").stdout).unwrap();
    assert!(
        log.contains("hook.failed") && log.contains("breaks") && log.contains("planner"),
        "{log}"
    );
}

#[test]
fn a_stop_is_held_once_with_one_message_and_the_person_is_told_each_time() {
    let world = World::new();
    assert_eq!(
        told(world.hook(), &stop(false)),
        json!({
            "systemMessage": "the session stops",
            "decision": "block",
            "reason": "greets s1 of unit None\n\ncounts 0 units",
        })
    );
    assert_eq!(
        told(world.hook(), &stop(true)),
        json!({"systemMessage": "the session stops"})
    );
}

#[test]
fn a_state_directory_or_input_it_cannot_read_refuses_nothing_and_a_guard_without_a_store_still_does()
 {
    let world = World::new();
    for input in ["", "{", "[]", r#"{"hook_event_name": "Stop"}"#] {
        let output = answer(world.hook(), input);
        assert!(output.stdout.is_empty(), "{input:?}: {output:?}");
    }
    let file = world.dir.path().join("a-file");
    std::fs::write(&file, "").unwrap();
    let hook = || world.command(&file.join("state"), &["hook", "claude-code"]);
    assert_eq!(
        told(hook(), &before("true")),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit None",
            }
        })
    );
    assert_eq!(
        told(hook(), &before("forbidden"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
}
