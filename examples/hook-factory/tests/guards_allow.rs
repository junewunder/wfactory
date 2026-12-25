#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SHREDS: &str = "cd office && shred --all";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn hears(&self, mut hook: Command, session: &str, command: &str) -> Option<String> {
        let call = json!({
            "session_id": session,
            "cwd": "/repo",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = hook
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(call.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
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

    fn runs(&self, session: &str, command: &str) -> Option<String> {
        self.hears(self.command(&["hook", "claude-code"]), session, command)
    }

    fn code(&self, session: &str) -> String {
        let said = self.runs(session, SHREDS).unwrap();
        let (_, code) = said.rsplit_once("hook-factory guards allow ").unwrap();
        code.to_owned()
    }

    fn allows(&self, args: &[&str]) -> Output {
        let mut command = self.command(&["guards", "allow"]);
        command.args(args).output().unwrap()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let output = self
            .command(&["log", "--json", "--name", name])
            .output()
            .unwrap();
        let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row["fields"].clone()).collect()
    }
}

#[test]
fn a_person_lets_the_refused_call_through_once_and_the_log_says_who_and_why() {
    let world = World::new();
    let code = world.code("s1");
    let allowed = world.allows(&[&code, "--why", "old drafts"]);
    assert!(allowed.status.success(), "{allowed:?}");
    let changed = format!("{SHREDS} --now");
    assert!(world.runs("s1", &changed).is_some());
    assert_eq!(world.runs("s1", SHREDS), None);
    assert_ne!(world.code("s1"), code);
    let logged = world.logged("guard.allowed");
    let [logged] = logged.as_slice() else {
        panic!("{logged:?}");
    };
    for (field, held) in [
        ("guard", "no-shred"),
        ("call", SHREDS),
        ("session", "s1"),
        ("by", "owner"),
        ("why", "old drafts"),
    ] {
        assert_eq!(logged[field], held, "{logged}");
    }
}

#[test]
fn an_unknown_code_is_refused_with_the_codes_that_can_still_be_allowed() {
    let world = World::new();
    let codes = ["s1", "s2"].map(|session| world.code(session));
    assert_ne!(codes[0], codes[1]);
    let refused = world.allows(&["zzzzz"]);
    assert!(!refused.status.success());
    let said = String::from_utf8(refused.stderr).unwrap();
    for named in ["no refusal", &codes[0], &codes[1], SHREDS] {
        assert!(said.contains(named), "no {named} in {said}");
    }
}

#[test]
fn a_session_cannot_allow_its_own_call_and_is_told_to_ask_the_person() {
    let world = World::new();
    let code = world.code("s1");
    for typed in [
        format!("hook-factory guards allow {code}"),
        format!("sh -c 'hook-factory guards allow {code} --for 2h'"),
    ] {
        let said = world.runs("s1", &typed).unwrap();
        assert!(said.contains("Ask the person"), "{said}");
        assert!(!said.contains("guards allow"), "{said}");
    }
    assert!(world.runs("s1", SHREDS).is_some());
}

#[test]
fn a_lanes_session_is_shown_no_code() {
    let world = World::new();
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "3");
    let said = world.hears(hook, "s1", SHREDS).unwrap();
    assert!(!said.contains("guards allow"), "{said}");
}
