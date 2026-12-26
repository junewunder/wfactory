#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SWITCHED_ON: &str = "HOOK_HELD_BRANCHES";
const NOT_SWITCHED_ON: &str = "HOOK_READY_GUARDS";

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
        git(&mine, &["push", "-q", "origin", "main"]);
        git(&mine, &["remote", "set-head", "origin", "main"]);
        world
    }

    fn mine(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("mine")
    }

    fn command(&self, guards: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.mine())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env(guards, "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn refusal(&self, guards: &str, command: &str) -> Option<String> {
        let input = json!({
            "session_id": "0193b3c4-held",
            "cwd": self.mine(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = self
            .command(guards, &["hook", "claude-code"])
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
            .command(guards, &["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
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
fn a_session_on_the_default_branch_is_sent_to_a_branch_with_its_changes() {
    let world = World::new();
    let mine = world.mine();
    std::fs::write(mine.join("a.rs"), "1").unwrap();
    git(&mine, &["add", "."]);
    let commit = "git commit -am x";
    assert_eq!(world.refusal(NOT_SWITCHED_ON, commit), None);
    let said = world.refusal(SWITCHED_ON, commit).unwrap();
    assert!(
        said.contains("main, the default branch of origin"),
        "{said}"
    );
    assert!(said.contains("`git switch -c NAME`"), "{said}");
    for passes in [
        "git switch -c fix && git commit -m x",
        "git pull --ff-only",
        "git status",
    ] {
        assert_eq!(world.refusal(SWITCHED_ON, passes), None, "{passes}");
    }

    git(&mine, &["switch", "-q", "-c", "fix"]);
    assert_eq!(world.refusal(SWITCHED_ON, commit), None);
    let said = world
        .refusal(SWITCHED_ON, "git push origin HEAD:main")
        .unwrap();
    assert!(said.contains("`git push -u origin fix`"), "{said}");
    let release = "git switch -c release/1 && git commit -m x";
    let said = world.refusal(SWITCHED_ON, release).unwrap();
    assert!(said.contains("`git switch -c NAME`"), "{said}");
    let after_a_pull = "git switch main && git pull --rebase && git commit -am x";
    assert!(world.refusal(SWITCHED_ON, after_a_pull).is_some());

    git(&mine, &["remote", "set-head", "origin", "--delete"]);
    let push = "git push origin HEAD:main";
    assert_eq!(world.refusal(SWITCHED_ON, push), None);
}
