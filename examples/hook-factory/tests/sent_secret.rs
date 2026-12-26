#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const TOKEN: &str = concat!("gh", "p_Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
const COMMITS: usize = 500;

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str], input: &str) {
    let mut git = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = git.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    assert!(git.wait().unwrap().success(), "git {args:?}");
}

fn shows_nothing_of_the_token(text: &str) {
    for start in 0..=TOKEN.len() - 8 {
        let run = &TOKEN[start..start + 8];
        assert!(!text.contains(run), "{run} is in {text}");
    }
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main", "a"], "");
        World { dir }
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("a")
    }

    fn command(&self, args: &[&str], limit: Option<&str>) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.folder())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_PACKS", "guards=sent-secret")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        if let Some(limit) = limit {
            command.env("HOOK_LIMIT_MS", limit);
        }
        command
    }

    fn hears(&self, command: &str, limit: Option<&str>) -> Value {
        let input = json!({
            "session_id": "0193b3c4-sent",
            "cwd": self.folder(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = self
            .command(&["hook", "claude-code"], limit)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap_or_default()
    }

    fn log(&self) -> String {
        let log = self
            .command(&["log", "--json", "--limit", "10000"], None)
            .output()
            .unwrap();
        String::from_utf8(log.stdout).unwrap()
    }
}

#[test]
fn neither_the_answer_nor_the_log_nor_a_kept_refusal_shows_the_token() {
    let world = World::new();
    std::fs::write(world.folder().join("a.rs"), format!("one\n{TOKEN}\n")).unwrap();
    git(&world.folder(), &["add", "a.rs"], "");
    for command in [
        String::from("git commit -m x"),
        format!("gh issue create -t a -b 'see {TOKEN}'"),
    ] {
        let said = world.hears(&command, Some("60000"));
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        shows_nothing_of_the_token(&said.to_string());
    }
    let log = world.log();
    assert_eq!(log.matches("\"guard.fired\"").count(), 2, "{log}");
    assert!(!log.contains("guard.broke"), "{log}");
    shows_nothing_of_the_token(&log);
    let kept = world.dir.path().join("state/guard-refusals");
    let mut read = 0;
    for file in std::fs::read_dir(kept).unwrap() {
        shows_nothing_of_the_token(&std::fs::read_to_string(file.unwrap().path()).unwrap());
        read += 1;
    }
    assert!(read > 0);
}

#[test]
fn a_push_of_500_commits_is_answered_within_the_time_for_guards() {
    let world = World::new();
    let mut history = String::new();
    for nth in 1..=COMMITS {
        let mut text = String::new();
        for line in 0..200 {
            writeln!(text, "let value_{line} = step({nth}, {line});").unwrap();
        }
        write!(
            history,
            "commit refs/heads/main\ncommitter Ada <a@example.com> {nth} +0000\ndata 1\nx\nM 100644 inline src/{nth}.rs\ndata {}\n{text}\n",
            text.len()
        )
        .unwrap();
    }
    git(&world.folder(), &["fast-import", "--quiet"], &history);
    let said = world.hears("git push ../remote main", None);
    let log = world.log();
    assert!(!log.contains("guard.broke"), "{log}");
    let said = said["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default();
    assert!(said.is_empty() || said.contains("not fully read"), "{said}");
}

#[test]
fn a_token_that_a_script_of_the_call_writes_and_commits_is_refused() {
    let world = World::new();
    let script = format!("#!/bin/sh\necho {TOKEN} > late\ngit add late\ngit commit -m x\n");
    std::fs::write(world.folder().join("a.sh"), script).unwrap();
    let said = world.hears("sh a.sh", Some("60000"));
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny", "{said}");
    let reason = said["permissionDecisionReason"].as_str().unwrap();
    assert!(
        reason.contains("in the scripts of this call, line 2"),
        "{reason}"
    );
    shows_nothing_of_the_token(reason);
}
