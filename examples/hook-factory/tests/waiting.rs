#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state/jobs")).unwrap();
        World { dir }
    }

    fn command(&self, args: &[&str]) -> Command {
        let at: &Path = self.dir.path();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), at);
        command
            .args(args)
            .current_dir(at)
            .env("WF_STATE_DIR", at.join("state"))
            .env("HOOK_READY_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn refusal(&self, command: &str) -> Option<String> {
        let input = json!({
            "session_id": "0193b3c4-waiting",
            "cwd": self.dir.path(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = self.command(&["hook", "claude-code"]).spawn().unwrap();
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
        assert!(!log.contains("guard.broke"), "{log}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        let reason = said["permissionDecisionReason"].as_str().unwrap();
        Some(reason.to_owned())
    }
}

#[test]
fn a_session_is_told_which_wait_never_ends_and_how_to_wait_for_a_job_instead() {
    let world = World::new();
    for refused in [
        "ssh host 'until ! pgrep -f \"run.sh\" >/dev/null; do sleep 5; done'",
        "ssh host 'until ! ps aux | grep run.sh | grep -v grep; do sleep 5; done'",
    ] {
        let said = world.refusal(refused).unwrap();
        assert!(said.contains("pgrep -A -f run.sh"), "{said}");
    }

    let said = world.refusal("until grep -q finished state/jobs/12.out; do sleep 5; done");
    let said = said.unwrap();
    assert!(said.contains("wf's job 12 by hand"), "{said}");
    assert!(said.contains("job wait 12 --timeout"), "{said}");

    for passes in [
        "until curl -s localhost:8080; do sleep 1; done",
        "until ! pgrep -A -f run.sh; do sleep 5; done",
        "until ! pgrep -x run; do sleep 5; done",
        "until grep -q finished other/jobs/12.out; do sleep 5; done",
    ] {
        assert_eq!(world.refusal(passes), None, "{passes}");
    }
}
