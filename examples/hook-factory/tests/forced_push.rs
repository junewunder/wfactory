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
            "session_id": "0193b3c4-forced",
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
fn a_session_is_told_what_its_forced_push_would_drop_and_how_to_merge_it() {
    let world = World::new();
    for passes in [
        "git push -o ci.skip",
        "git push --force-with-lease origin topic",
    ] {
        assert_eq!(world.refusal(passes), None, "{passes}");
    }
    for refused in ["git push origin +HEAD:main", "git push -fu origin main"] {
        let said = world.refusal(refused).unwrap();
        assert!(said.contains("main, the default branch"), "{said}");
    }

    git(world.dir.path(), &["clone", "-q", "remote", "theirs"]);
    let theirs = world.dir.path().join("theirs");
    git(&theirs, &["checkout", "-q", "topic"]);
    git(&theirs, &["commit", "-q", "--allow-empty", "-m", "Theirs"]);
    git(&theirs, &["push", "-q", "origin", "topic"]);
    git(&world.mine(), &["fetch", "-q"]);
    let leased = "git push --force-with-lease origin topic";
    let said = world.refusal(leased).unwrap();
    assert!(said.contains("\"Theirs\" by Ada ("), "{said}");
    assert!(said.contains("`git merge origin/topic`"), "{said}");

    git(&world.mine(), &["config", "remote.origin.mirror", "true"]);
    let said = world.refusal("git push").unwrap();
    assert!(said.contains("mirroring push"), "{said}");
}

#[test]
fn a_forced_push_inside_a_script_is_refused_with_its_line_unless_the_script_is_committed() {
    let world = World::new();
    let script = "#!/bin/sh\nset -e\ngit push --force origin main\n";
    let in_one_call = format!("cat > a.sh <<'E'\n{script}E\nbash a.sh");
    let said = world.refusal(&in_one_call).unwrap();
    assert!(said.starts_with("Found in a.sh:3, a script"), "{said}");
    assert!(said.contains("main, the default branch"), "{said}");

    let release = world.mine().join("release.sh");
    std::fs::write(&release, script).unwrap();
    let said = world.refusal("sh release.sh").unwrap();
    assert!(
        said.starts_with("Found in release.sh:3, a script"),
        "{said}"
    );
    git(&world.mine(), &["add", "release.sh"]);
    git(&world.mine(), &["commit", "-qm", "Release"]);
    assert_eq!(world.refusal("sh release.sh"), None);
    std::fs::write(&release, format!("{script}echo done\n")).unwrap();
    assert!(world.refusal("sh release.sh").is_some());

    assert_eq!(world.refusal("sh missing.sh"), None);
    let log = world
        .command(&["log", "--json", "--limit", "10000"])
        .output()
        .unwrap();
    let log = String::from_utf8(log.stdout).unwrap();
    let not_read: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("guard.script_not_read"))
        .collect();
    assert!(
        matches!(not_read.as_slice(), [one] if one.contains("missing.sh") && one.contains("\"missing\"")),
        "{not_read:?}"
    );
    assert!(log.contains("a.sh:3"), "{log}");
}
