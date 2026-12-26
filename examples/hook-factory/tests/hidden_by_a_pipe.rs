#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-piped";
const TWO_FAILED: &str = "    tests::b

test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

error: test failed, to rerun pass `--lib`";
const ALL_PASSED: &str =
    "test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const PIPED: &str = "cargo test 2>&1 | tail -5";
const BUILT: &str = "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.1s";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.repo().join("sub")).unwrap();
        let made = command_in_world("git", world.dir.path())
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.repo())
            .status()
            .unwrap();
        assert!(made.success());
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_HIDDEN_BY_A_PIPE", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in ["CLAUDE_PID", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(unset);
        }
        command
    }

    fn hears(&self, hook: &mut Command, event: &str, fields: &Value) -> Option<String> {
        let mut input = json!({"session_id": SESSION, "cwd": self.repo()});
        input["hook_event_name"] = json!(event);
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("hook.failed"), "{log}");
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        assert_eq!(answer.get("decision"), None, "{answer}");
        let said = answer.pointer("/hookSpecificOutput/additionalContext")?;
        Some(said.as_str().unwrap().to_owned())
    }

    fn told(&self, command: &str, stdout: &str) -> Option<String> {
        self.hears(
            &mut self.command(&["hook", "claude-code"]),
            "PostToolUse",
            &json!({
                "tool_name": "Bash",
                "tool_input": {"command": command},
                "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false},
            }),
        )
    }
}

#[test]
fn a_failed_check_behind_a_pipe_is_told_with_its_count_its_name_and_whose_exit_code_it_was() {
    let world = World::new();
    assert_eq!(
        world.told(PIPED, TWO_FAILED).unwrap(),
        "The check failed, though this call came back as a success: the output of `cargo test` shows 2 failures. The exit code of a pipe is that of its last program, here `tail`, and not of the check. The factory offers check \"tests\": run_check with check \"tests\" tells how it ended and what failed."
    );
    for (command, names_the_check) in [
        ("(cargo test) 2>&1 | tail -5; echo done", true),
        ("sh -c 'cargo test' 2>&1 | grep -A9 failures", true),
        ("cargo test -p other 2>&1 | tail -5", false),
        ("cd sub && cargo test 2>&1 | tail -5", false),
        ("make check | tail -5", false),
    ] {
        let said = world.told(command, TWO_FAILED).unwrap();
        assert!(said.contains(" shows 2 failures."), "{command}: {said}");
        assert_eq!(said.contains("run_check"), names_the_check, "{command}");
    }
    let not_compiled = "error: could not compile `a` (lib) due to 1 previous error";
    let said = world
        .told("cargo test | tail -3; cargo clippy | tail -1", not_compiled)
        .unwrap();
    let both = "A check failed, though this call came back as a success: the output of `cargo test` and `cargo clippy` shows 1 failure.";
    assert!(said.starts_with(both), "{said}");
}

#[test]
fn a_pass_a_command_that_runs_no_check_and_an_exit_code_that_was_kept_are_not_told() {
    let world = World::new();
    for (command, stdout) in [
        (PIPED, ALL_PASSED),
        ("cargo clippy 2>&1 | tail -1", BUILT),
        ("grep FAILED old.log", TWO_FAILED),
        ("grep FAILED old.log | head", TWO_FAILED),
        ("cat test.log | tail -5", TWO_FAILED),
        ("echo 'cargo test | tail'", TWO_FAILED),
        ("cargo test", TWO_FAILED),
        ("cargo test --help | head", ""),
        ("cargo test | tail -5; exit ${PIPESTATUS[0]}", ""),
        ("eslint . | tail -5", ""),
    ] {
        assert_eq!(world.told(command, stdout), None, "{command}");
    }
    let failed = json!({
        "tool_name": "Bash",
        "tool_input": {"command": format!("set -o pipefail; {PIPED}")},
        "error": format!("Exit code 101\n{TWO_FAILED}"),
    });
    let mut hook = world.command(&["hook", "claude-code"]);
    assert_eq!(world.hears(&mut hook, "PostToolUseFailure", &failed), None);
    assert!(world.told(PIPED, TWO_FAILED).is_some());
}

#[test]
fn a_result_that_cannot_be_told_from_what_is_left_is_called_unknown_once_in_a_session() {
    let world = World::new();
    assert_eq!(
        world.told("cargo test 2>&1 | head -1", BUILT).unwrap(),
        "The result of `cargo test` is unknown: what the pipe left of the output says neither that it passed nor that it failed, and the exit code is that of `head`, the last program of the pipe, so call run_check with check \"tests\" to learn it."
    );
    assert_eq!(world.told("cargo test 2>&1 | tail -1", ""), None);
    assert_eq!(world.told("pytest | tail -1", ""), None);
    assert!(world.told(PIPED, TWO_FAILED).is_some());
}

#[test]
fn a_units_session_hears_of_the_failure_and_not_of_checks_it_may_not_be_offered() {
    let world = World::new();
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("WF_UNIT", "1")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "1");
    let call = json!({
        "tool_name": "Bash",
        "tool_input": {"command": PIPED},
        "tool_response": {"stdout": TWO_FAILED},
    });
    let said = world.hears(&mut hook, "PostToolUse", &call).unwrap();
    assert!(said.contains(" shows 2 failures."), "{said}");
    assert!(!said.contains("run_check"), "{said}");
}
