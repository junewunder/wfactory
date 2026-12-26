#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", "remote"],
        );
        git(dir.path(), &["init", "-q", "-b", "main", "mine"]);
        let world = World { dir };
        let mine = world.mine();
        git(&mine, &["remote", "add", "origin", "../remote"]);
        git(&mine, &["commit", "-q", "--allow-empty", "-m", "Start"]);
        git(&mine, &["push", "-q", "origin", "main", "main:topic"]);
        git(&mine, &["checkout", "-q", "-b", "topic"]);
        world
    }

    fn mine(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("mine")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.mine())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_READY_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn refusal(&self, command: &str) -> Option<String> {
        let input = json!({
            "session_id": "0193b3c4-pushed",
            "cwd": self.mine(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = self
            .command(&["hook", "claude-code"])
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
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.failed"), "{log}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(
            said["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }
}

#[test]
fn a_session_that_would_rewrite_a_pushed_commit_is_given_what_to_do_instead() {
    let world = World::new();
    let mine = world.mine();
    let amend = "git commit --amend --allow-empty -m Again";
    let said = world.refusal(amend).unwrap();
    assert!(said.contains("\"Start\" by Ada ("), "{said}");

    git(&mine, &["commit", "-q", "--allow-empty", "-m", "Mine"]);
    std::fs::write(mine.join("file"), "a").unwrap();
    git(&mine, &["add", "file"]);
    for passes in [
        amend,
        "git rebase main",
        "git rebase --continue",
        "git pull --rebase origin topic",
        "git reset file",
        "git reset --soft HEAD~1",
    ] {
        assert_eq!(world.refusal(passes), None, "{passes}");
    }

    git(&mine, &["push", "-q", "origin", "topic"]);
    git(&mine, &["checkout", "-q", "main"]);
    git(&mine, &["commit", "-q", "--allow-empty", "-m", "Moved on"]);
    git(&mine, &["push", "-q", "origin", "main"]);
    git(&mine, &["checkout", "-q", "topic"]);
    let said = world.refusal("git rebase origin/main").unwrap();
    assert!(said.contains("`git merge origin/main`"), "{said}");
    let said = world.refusal("git reset --soft HEAD~1").unwrap();
    assert!(said.contains("commits off topic"), "{said}");
}
