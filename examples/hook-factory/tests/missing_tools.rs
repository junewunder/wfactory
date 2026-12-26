#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-opened";
const NEVER_STARTED: &str = "its tool server never started";
const ENDED: &str = "its tool server ended while the session went on";
const MOVED: &str = "the factory moved to a newer build";
const RULES_LEFT: &str = "Fold by hand.";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with_no_tools() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(world.checkout())
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let manifest = world.checkout().join("examples/hook-factory/Cargo.toml");
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(manifest, "").unwrap();
        world
    }

    fn new() -> World {
        let world = World::with_no_tools();
        let installed = world.command(&["mcp", "--install"]).output().unwrap();
        assert!(installed.status.success(), "{installed:?}");
        world
    }

    fn checkout(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.checkout().join(".wf")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.checkout())
            .env("WF_STATE_DIR", self.state_dir())
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("CLAUDE_CODE_SESSION_ID", SESSION)
            .env("HOOK_MISSING_TOOLS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("HOOK_HANDLERS")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn answer(&self, mut hook: Command, session: &str, event: &str, fields: &Value) -> Value {
        let mut input =
            json!({"session_id": session, "cwd": self.checkout(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let Output { status, stdout, .. } = child.wait_with_output().unwrap();
        assert!(status.success());
        if stdout.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&stdout).unwrap()
        }
    }

    fn starts(&self, session: &str, source: &str) {
        let hook = self.command(&["hook", "claude-code"]);
        let told = self.answer(hook, session, "SessionStart", &json!({"source": source}));
        assert_eq!(told, Value::Null);
    }

    fn prompt_of(&self, session: &str, prompt: &str) -> Value {
        let hook = self.command(&["hook", "claude-code"]);
        self.answer(
            hook,
            session,
            "UserPromptSubmit",
            &json!({"prompt": prompt}),
        )
    }

    fn assert_told(&self, says: &str) {
        let told = self.prompt_of(SESSION, "go on");
        let line = told["systemMessage"].as_str().unwrap_or_default();
        assert!(line.contains(says) && line.lines().count() == 1, "{told}");
        let rules = told["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default();
        assert!(rules.ends_with(&format!("\n{RULES_LEFT}")), "{told}");
        assert!(!rules.contains("start_job"), "{told}");
        self.assert_quiet("it is told once");
    }

    fn assert_quiet(&self, why: &str) {
        assert_eq!(self.prompt_of(SESSION, "go on"), Value::Null, "{why}");
    }

    fn a_minute_passes(&self) {
        for watch in std::fs::read_dir(self.state_dir().join("tools-watch")).unwrap() {
            let path = watch.unwrap().path();
            if path.extension().is_none() {
                continue;
            }
            let mut watch: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            watch["awaited_since"] = json!("2026-01-01T00:00:00Z");
            std::fs::write(&path, watch.to_string()).unwrap();
        }
    }

    fn state(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.state_dir().join("state.db")).unwrap()
    }

    fn sessions_last_an_hour(&self) {
        self.state()
            .execute(
                "UPDATE opened_session SET seen_at = started_at + 3600000",
                [],
            )
            .unwrap();
    }

    fn status(&self) -> (Value, String) {
        let answer = |args: &[&str]| {
            let Output { status, stdout, .. } = self.command(args).output().unwrap();
            assert!(status.success());
            String::from_utf8(stdout).unwrap()
        };
        let shown: Value = serde_json::from_str(&answer(&["--json", "status"])).unwrap();
        (shown["opened_sessions"].clone(), answer(&["status"]))
    }

    fn server(&self) -> Server {
        let mut command = self.command(&["mcp"]);
        command.env_remove("CLAUDE_PID").stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let mut server = Server {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        server.asks("ping", &json!({}));
        server
    }
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn asks(&mut self, method: &str, params: &Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn dies(self) {
        drop(self);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_server_that_never_started_is_told_once_and_one_that_came_later_and_died_once_more() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.assert_quiet("the server may still be starting");
    world.a_minute_passes();
    world.starts(SESSION, "compact");
    world.assert_told(NEVER_STARTED);

    let server = world.server();
    world.assert_quiet("a server that comes up later is no fault");
    server.dies();
    world.assert_told(ENDED);

    world.server().dies();
    world.assert_told(ENDED);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn an_approval_that_was_refused_and_one_never_asked_for_are_said_to_look_the_same() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.a_minute_passes();
    let told = world.prompt_of(SESSION, "go on");
    let line = told["systemMessage"].as_str().unwrap();
    for says in [
        "hook-factory",
        "whether the approval was refused or never asked for cannot be told from here",
        "/mcp",
    ] {
        assert!(line.contains(says), "{line}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_resumed_session_waits_for_its_server_again() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.a_minute_passes();
    world.starts(SESSION, "resume");
    world.assert_quiet("its new server may still be starting");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_healthy_session_and_the_one_after_a_clear_hear_nothing_until_their_server_dies() {
    let world = World::new();
    world.starts(SESSION, "startup");
    let server = world.server();
    world.assert_quiet("it is served");
    let log = world.state_dir().join("log.db");
    let aside = world.dir.path().join("aside.db");
    std::fs::rename(&log, &aside).unwrap();
    world.assert_quiet("it is served");
    assert!(!log.exists(), "a healthy session's prompt opens no log");
    std::fs::rename(&aside, &log).unwrap();
    world.starts("after-the-clear", "clear");
    world.a_minute_passes();
    world.assert_quiet("it is served");
    assert_eq!(
        world.prompt_of("after-the-clear", "go on"),
        Value::Null,
        "the server outlives the cleared session"
    );
    server.dies();
    let told = world.prompt_of("after-the-clear", "go on").to_string();
    assert!(told.contains(ENDED), "{told}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_server_that_ended_for_a_newer_build_is_told_as_that() {
    let world = World::new();
    world.starts(SESSION, "startup");
    let mut server = world.server();
    let sql = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    let understood: i64 = sql
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    sql.pragma_update(None, "user_version", understood + 1)
        .unwrap();
    let call = json!({"name": "past_answers", "arguments": {"words": "anything"}});
    let refused = server.asks("tools/call", &call);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    server.child.wait().unwrap();
    world.assert_told(MOVED);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_repository_that_serves_no_tools_never_gets_the_line() {
    let world = World::with_no_tools();
    world.starts(SESSION, "startup");
    world.a_minute_passes();
    world.assert_quiet("no .mcp.json names its server");
    let other = json!({"mcpServers": {"wf": {"command": "another"}}});
    std::fs::write(world.checkout().join(".mcp.json"), other.to_string()).unwrap();
    world.assert_quiet("the server named wf is not the factory's");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_harness_that_is_being_built_is_not_missing_yet() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.a_minute_passes();
    let kept = world.checkout().join(".git/wf-build");
    std::fs::create_dir_all(&kept).unwrap();
    let build = std::fs::File::create(kept.join("lock")).unwrap();
    build.lock().unwrap();
    world.assert_quiet("the launcher builds it");
    drop(build);
    world.assert_told(NEVER_STARTED);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn neither_a_lanes_session_nor_a_programs_prompt_is_told() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.a_minute_passes();
    let mut lanes = world.command(&["hook", "claude-code"]);
    lanes.envs([("WF_UNIT", "7"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "9")]);
    let prompt = json!({"prompt": "go on"});
    assert_eq!(
        world.answer(lanes, SESSION, "UserPromptSubmit", &prompt),
        Value::Null
    );
    let notice = "<task-notification>\n<task-id>1</task-id>\n</task-notification>";
    assert_eq!(world.prompt_of(SESSION, notice), Value::Null);
    world.assert_told(NEVER_STARTED);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn status_counts_a_session_without_tools_and_gives_the_last_reason_it_was_told() {
    let world = World::new();
    world.starts(SESSION, "startup");
    world.sessions_last_an_hour();
    world.a_minute_passes();
    world.assert_told(NEVER_STARTED);
    let (figures, text) = world.status();
    assert_eq!(figures["without_tools"], 1, "{figures}");
    assert_eq!(
        figures["reasons"][0]["reason"], "no_server_came",
        "{figures}"
    );
    assert!(text.contains("1 of 1 sessions seen"), "{text}");

    let server = world.server();
    world.assert_quiet("it is served");
    let (figures, text) = world.status();
    assert_eq!(
        (&figures["opened"], &figures["without_tools"]),
        (&json!(1), &json!(0))
    );
    assert!(!text.contains("sessions seen"), "{text}");

    server.dies();
    world.assert_told(ENDED);
    let (figures, _) = world.status();
    assert_eq!(figures["reasons"][0]["reason"], "server_died", "{figures}");
}

#[test]
fn status_counts_a_session_whose_hooks_could_not_open_the_state() {
    let world = World::new();
    let sql = world.state();
    let understood: i64 = sql
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    sql.pragma_update(None, "user_version", understood + 1)
        .unwrap();
    let hook = world.command(&["hook", "claude-code"]);
    let told = world.answer(hook, SESSION, "SessionStart", &json!({"source": "startup"}));
    let told = told["systemMessage"].as_str().unwrap();
    assert!(told.contains("need its state do not work"), "{told}");
    rusqlite::Connection::open(world.state_dir().join("log.db"))
        .unwrap()
        .execute("UPDATE event SET at = at - 3600000000", [])
        .unwrap();
    world.starts(SESSION, "resume");
    sql.pragma_update(None, "user_version", understood).unwrap();
    let (figures, text) = world.status();
    assert_eq!(figures["opened"], 1, "{figures}");
    assert_eq!(
        figures["reasons"][0]["reason"], "state_not_opened",
        "{figures}"
    );
    assert!(
        text.contains("no build here could open the state")
            && text.contains("1 session in the last 7 days had hooks that could not open"),
        "{text}"
    );
}
