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

    fn guarded(&self) -> Command {
        let mut hook = self.hook();
        hook.env_remove("HOOK_HANDLERS").env("HOOK_GUARDS", "1");
        hook
    }

    fn logged(&self) -> String {
        let log = self.command(&self.state_dir(), &["log", "--json"]);
        String::from_utf8(answer(log, "").stdout).unwrap()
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
fn with_no_handler_every_moment_is_quiet_and_quick_and_leaves_no_state_directory() {
    let world = World::new();
    for input in [
        at("SessionStart", json!({"source": "startup"})),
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
            let mut hook = world.hook();
            hook.env_remove("HOOK_HANDLERS");
            #[expect(
                clippy::disallowed_methods,
                reason = "the test measures how long the command takes"
            )]
            let began = Instant::now();
            let output = answer(hook, &input.to_string());
            quickest = quickest.min(began.elapsed());
            assert!(
                output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
            if quickest <= Duration::from_millis(50) {
                break;
            }
        }
        assert!(
            quickest <= Duration::from_millis(50),
            "{input} took {quickest:?} at best"
        );
    }
    assert!(!world.state_dir().exists());
    assert_eq!(std::fs::read_dir(world.dir.path()).unwrap().count(), 0);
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

#[test]
fn a_call_no_guard_matches_is_quiet_and_leaves_no_state_directory() {
    let world = World::new();
    for input in [
        before("shred draft"),
        before("echo 'shred --all'"),
        at("Stop", json!({})),
        at(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "shred --all"}}),
        ),
    ] {
        let output = answer(world.guarded(), &input.to_string());
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }
    assert!(!world.state_dir().exists());
}

#[test]
fn a_guard_answers_beside_the_handlers_and_logs_whose_call_it_was() {
    let world = World::new();
    let mut call = before("cd office && shred --all; print draft");
    call["agent_id"] = json!("a1");
    let mut hook = world.guarded();
    hook.env("HOOK_HANDLERS", "1")
        .env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "2")
        .env("WF_EFFECT", "9");
    assert_eq!(
        told(hook, &call),
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "greets s1 of unit Some(7)\n\ncounts 0 units",
                "permissionDecision": "deny",
                "permissionDecisionReason": "Shredded paper cannot be put back. Name the sheets, as in shred SHEET.\n\nThe printer is slow. Read it on the screen.",
            }
        })
    );
    let log = world.logged();
    for fields in [
        json!({"guard": "no-shred", "answer": "refuse"}),
        json!({"guard": "jams", "answer": "warn"}),
    ] {
        let named = |line: &&str| {
            line.contains("guard.fired")
                && line.contains(fields["guard"].as_str().unwrap())
                && line.contains(fields["answer"].as_str().unwrap())
        };
        let fired: Vec<&str> = log.lines().filter(named).collect();
        assert_eq!(fired.len(), 1, "{log}");
        for part in ["\"s1\"", "\"a1\"", "\"unit\":7"] {
            assert!(fired[0].contains(part), "{part} in {}", fired[0]);
        }
    }
}

#[test]
fn an_edit_is_warned_about_by_where_it_is_in_the_checkout() {
    let world = World::new();
    let edit = |file: &str| {
        at(
            "PreToolUse",
            json!({"tool_name": "Edit", "tool_input": {"file_path": file}}),
        )
    };
    let warned = told(world.guarded(), &edit("/repo/generated/a.rs"));
    let said = &warned["hookSpecificOutput"];
    assert_eq!(
        said["additionalContext"],
        "The next build writes this file again. Edit what it is generated from."
    );
    assert!(said["permissionDecision"].is_null(), "{said}");
    let output = answer(world.guarded(), &edit("/repo/src/a.rs").to_string());
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn a_guard_whose_function_panics_lets_the_call_through_and_the_log_names_it() {
    let world = World::new();
    let output = answer(world.guarded(), &before("jam").to_string());
    assert!(output.stdout.is_empty(), "{output:?}");
    let log = world.logged();
    assert!(
        log.contains("guard.failed") && log.contains("the printer is jammed"),
        "{log}"
    );
}
