#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use test_services::command_in_world;

const SET_BY_AGENT_APPS: &[&str] = &[
    "WF_UNIT",
    "WF_REVIEW",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
    "CODEX_THREAD_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "OPENCODE",
    "AI_AGENT",
];
const LOOK: &str = "page look";

struct World {
    dir: tempfile::TempDir,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        world.git(&["checkout", "-q", "-b", "work"]);
        world.writes("pages/index.html", "one\n");
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.repo())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn writes(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        for name in SET_BY_AGENT_APPS {
            command.env_remove(name);
        }
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.state_dir())
            .env("HOOK_BY_EYE", "1")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::null());
        command
    }

    fn runs(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn saw(&self, seen: &str, said: &str) -> String {
        let ran = self.runs(&["saw", LOOK, seen, said]);
        assert!(ran.status.success(), "{ran:?}");
        text(&ran.stdout)
    }

    fn by_eye(&self) -> Value {
        let ran = self.runs(&["--json", "needed-checks"]);
        assert!(ran.status.success(), "{ran:?}");
        let needed: Value = serde_json::from_slice(&ran.stdout).unwrap();
        assert_eq!(needed["by_eye"].as_array().unwrap().len(), 1, "{needed}");
        needed["by_eye"][0].clone()
    }
}

#[test]
fn a_person_settles_a_look_with_saw_and_every_session_reads_what_they_said() {
    let world = World::new();
    world.runs(&["job", "sweep"]);
    let waiting = world.by_eye();
    assert_eq!(waiting["seen"], "waits_for_a_person");
    assert_eq!(waiting["do_this"], "Open pages/index.html in a browser.");

    let kept = world.saw("wrong", "The title sits left");
    assert!(
        kept.starts_with("Kept until a file under pages/** changes"),
        "{kept}"
    );
    let verified = text(&world.runs(&["verified"]).stdout);
    let failed = "- page look: failed at";
    assert!(
        verified.contains(failed) && verified.contains("The title sits left"),
        "{verified}"
    );

    world.saw("right", "The title is centred now");
    world.writes("src/a", "elsewhere\n");
    let settled = world.by_eye();
    assert_eq!(settled["seen"], "as_it_should_be");
    assert_eq!(settled["said"], "The title is centred now");
    world.writes("pages/index.html", "two\n");
    assert_eq!(world.by_eye()["seen"], "waits_for_a_person");
}

#[test]
fn saw_keeps_nothing_where_an_agent_app_started_it_and_names_the_variable() {
    let world = World::new();
    let to_another_machine = ["--machine", "elsewhere", "saw", LOOK, "right", "good"];
    for name in SET_BY_AGENT_APPS {
        for args in [&to_another_machine[2..], &to_another_machine[..]] {
            let ran = world.command(args).env(name, "1").output().unwrap();
            assert_eq!(ran.status.code(), Some(1), "{name}: {ran:?}");
            let why = text(&ran.stderr);
            assert!(why.contains(&format!("{name} is set here")), "{why}");
        }
    }
    assert!(
        !world.state_dir().exists(),
        "a refused answer makes nothing"
    );
    world.runs(&["job", "sweep"]);
    assert_eq!(world.by_eye()["seen"], "waits_for_a_person");
}

#[test]
fn a_session_is_told_what_waits_for_a_person_and_has_no_tool_that_answers() {
    use std::io::{BufRead, BufReader, Write};

    let world = World::new();
    let mut server = world
        .command(&["mcp"])
        .env("CLAUDE_CODE_SESSION_ID", "a-session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut asks = server.stdin.take().unwrap();
    for request in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"needed_checks","arguments":{}}}"#,
    ] {
        writeln!(asks, "{request}").unwrap();
    }
    let answers: Vec<Value> = BufReader::new(server.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .take(3)
        .collect();
    drop(asks);
    server.wait().unwrap();
    let of = |id: i64| answers.iter().find(|answer| answer["id"] == id).unwrap();
    let instructions = of(1)["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("Checks only a person can do: page look."),
        "{instructions}"
    );
    let tools = of(2)["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["name"] != "saw"), "{tools:?}");
    let told = of(3)["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        told.contains("page look, called for by pages/index.html: waits for a person"),
        "{told}"
    );
}
