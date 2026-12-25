#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-unguarded";
const THREAD: &str = "0193b3c4-codex";
const NOT_RUNNING: &str = "are not running in this session";
const SHREDS: &str = "cd office && shred --all";

struct World {
    dir: tempfile::TempDir,
    guards: bool,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            guards: true,
        };
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(world.checkout())
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        world
    }

    fn without_guards() -> World {
        World {
            guards: false,
            ..World::new()
        }
    }

    fn checkout(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.checkout())
            .env("WF_STATE_DIR", self.checkout().join(".wf"))
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in [
            "CLAUDE_PID",
            "CLAUDE_CODE_SESSION_ID",
            "T3CODE_THREAD_ID",
            "HOOK_HANDLERS",
            "HOOK_GUARDS",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        if self.guards {
            command.env("HOOK_GUARDS", "1");
        }
        command
    }

    fn hears(&self, app: &str, session: &str, event: &str, fields: &Value) -> Value {
        let mut input =
            json!({"session_id": session, "cwd": self.checkout(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self.command(&["hook", app]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap_or_default()
    }

    fn hears_of_a_command(&self, app: &str, event: &str, command: &str) -> Value {
        let call = json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {"stdout": ""},
        });
        self.hears(app, SESSION, event, &call)
    }

    fn prompts(&self, app: &str, session: &str) {
        self.hears(app, session, "UserPromptSubmit", &json!({"prompt": "Why?"}));
    }

    fn server(&self) -> Server {
        self.server_with(&[("CLAUDE_CODE_SESSION_ID", SESSION)])
    }

    fn server_with(&self, vars: &[(&str, &str)]) -> Server {
        let mut command = self.command(&["mcp"]);
        command.envs(vars.iter().copied()).stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        Server {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn answers(&mut self, meta: &Value) -> String {
        let call = json!({"name": "past_answers", "arguments": {"words": "any"}, "_meta": meta});
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call});
        writeln!(self.stdin, "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        let content = answer["result"]["content"].as_array().unwrap();
        let texts: Vec<&str> = content
            .iter()
            .map(|part| part["text"].as_str().unwrap())
            .collect();
        texts.join("\n\n")
    }

    fn answer(&mut self) -> String {
        self.answers(&json!({}))
    }

    fn assert_quiet(&mut self, why: &str) {
        let said = self.answer();
        assert!(!said.contains(NOT_RUNNING), "{why}: {said}");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_session_no_hook_was_heard_of_is_told_once_after_its_first_call_also_by_the_next_server() {
    let world = World::new();
    world.server().assert_quiet("nothing was called before");
    let mut restarted = world.server();
    let said = restarted.answer();
    assert!(said.contains(NOT_RUNNING), "{said}");
    assert!(
        said.contains("- no-shred: Shredded paper cannot be put back."),
        "{said}"
    );
    assert!(!said.contains("- generated:"), "it only warns: {said}");
    restarted.assert_quiet("it is told once");
    world.server().assert_quiet("it is told once in a session");
}

#[test]
fn a_session_that_a_hook_was_heard_of_is_told_nothing() {
    let world = World::new();
    world.prompts("claude-code", SESSION);
    let mut server = world.server();
    for _ in 0..3 {
        server.assert_quiet("its hooks run");
    }
    let world = World::new();
    let mut server = world.server();
    server.assert_quiet("nothing was called before");
    world.prompts("claude-code", SESSION);
    server.assert_quiet("a hook was heard since");
}

#[test]
fn a_factory_without_guards_says_nothing() {
    let world = World::without_guards();
    let mut server = world.server();
    for _ in 0..3 {
        server.assert_quiet("there is no guard");
    }
}

#[test]
fn a_codex_thread_is_told_only_when_none_of_its_own_events_was_heard() {
    let meta = json!({"threadId": THREAD});
    let untrusted = World::new();
    untrusted.prompts("codex", "another-thread");
    let mut server = untrusted.server_with(&[]);
    assert!(!server.answers(&meta).contains(NOT_RUNNING));
    let said = server.answers(&meta);
    assert!(
        said.contains(NOT_RUNNING) && said.contains("--app codex"),
        "{said}"
    );
    let trusted = World::new();
    trusted.prompts("codex", THREAD);
    let mut server = trusted.server_with(&[]);
    for _ in 0..3 {
        let said = server.answers(&meta);
        assert!(!said.contains(NOT_RUNNING), "{said}");
    }
}

#[test]
fn a_session_of_an_app_that_gives_no_id_is_told_once_unless_an_app_like_it_was_heard() {
    let world = World::new();
    let mut server = world.server_with(&[]);
    server.assert_quiet("nothing was called before");
    let said = server.answer();
    assert!(said.contains("Which app this is cannot be told"), "{said}");
    drop(server);
    world
        .server_with(&[])
        .assert_quiet("the app's process heard it");
    let world = World::new();
    world.prompts("claude-code", "of-no-known-process");
    let mut server = world.server_with(&[]);
    for _ in 0..3 {
        server.assert_quiet("a hook was heard that may be of this app");
    }
}

#[test]
fn a_hook_that_could_not_open_the_state_counts_as_heard() {
    let world = World::new();
    let mut server = world.server();
    server.assert_quiet("nothing was called before");
    let state = world.checkout().join(".wf/state.db");
    let mut state = rusqlite::Connection::open(state).unwrap();
    let writer = state
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    world.prompts("claude-code", SESSION);
    drop(writer);
    server.assert_quiet("its hooks run, though they left no record");
}

#[test]
fn an_app_that_tells_of_a_call_only_after_it_hears_that_it_ran_and_how_to_undo_it() {
    for (app, reply) in [
        ("claude-code", "/hookSpecificOutput/additionalContext"),
        ("codex", "/hookSpecificOutput/additionalContext"),
    ] {
        let world = World::new();
        let told = world.hears_of_a_command(app, "PostToolUse", SHREDS);
        let said = told.pointer(reply).and_then(Value::as_str).unwrap();
        assert!(
            said.starts_with(&format!("This ran: `{SHREDS}`.")),
            "{said}"
        );
        assert!(
            said.contains("To undo it: Print the sheets again."),
            "{said}"
        );
        for wrong in ["refuse", "guards allow"] {
            assert!(!told.to_string().contains(wrong), "{told}");
        }
        assert_eq!(told.get("decision"), None, "{told}");
        let quiet = world.hears_of_a_command(app, "PostToolUse", "ls");
        assert!(!quiet.to_string().contains("This ran"), "{quiet}");
    }
}

#[test]
fn an_app_that_tells_of_calls_before_they_run_is_not_told_of_them_again_after() {
    let world = World::new();
    let warned = world.hears_of_a_command("claude-code", "PreToolUse", "print draft");
    assert!(
        warned.to_string().contains("The printer is slow"),
        "{warned}"
    );
    let after = world.hears_of_a_command("claude-code", "PostToolUse", "print draft");
    assert_eq!(after, Value::Null);
}
