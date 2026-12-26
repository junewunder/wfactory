#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SCRIPT_TOOLS_ENV: &str = "TOOL_FACTORY_SCRIPT_TOOLS";
const FOLDER: &str = "lookups";
const FIND: &str = "description = \"Find the notes that hold a word\"\ntime = \"30s\"\n\n[input.word]\ntype = \"string\"\ndescription = \"The word\"\n";

struct Repo(tempfile::TempDir);

struct Server {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::create_dir(dir.path().join(FOLDER)).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "a $(b) lamp\na moth\n").unwrap();
        Repo(dir)
    }

    fn tool(&self, name: &str, declared: &str, script: &str) {
        let folder = self.0.path().join(FOLDER);
        std::fs::write(folder.join(format!("{name}.toml")), declared).unwrap();
        let script = format!("#!/bin/sh\n{script}\n");
        os::write_program(folder.join(format!("{name}.sh")), script).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, self.0.path());
        command
            .args(args)
            .current_dir(self.0.path())
            .env(SCRIPT_TOOLS_ENV, FOLDER);
        for unset in [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn server(&self) -> Server {
        let mut child = self
            .command(&["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Server { child, stdout }
    }
}

impl Server {
    fn asks(&mut self, method: &str, params: Value) {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.asks(method, params);
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        reply["result"].take()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} did not happen within 30s");
}

fn child_in(file: &Path) -> Option<String> {
    let pid = std::fs::read_to_string(file).ok()?;
    pid.ends_with('\n').then(|| pid.trim().to_owned())
}

fn runs(pid: &str) -> bool {
    let sent = Command::new("kill").args(["-0", pid]).output().unwrap();
    sent.status.success()
}

#[test]
fn a_script_with_a_declaration_is_listed_and_answers_and_a_broken_one_is_named_at_the_start() {
    let repo = Repo::new();
    repo.tool("find_word", FIND, "grep -F -- \"$INPUT_WORD\" notes.txt");
    repo.tool("mute", "time = \"1s\"\n", ":");
    let alone: PathBuf = [FOLDER, "alone.toml"].iter().collect();
    std::fs::write(repo.0.path().join(&alone), FIND).unwrap();

    let mut server = repo.server();
    let told = server.request("initialize", json!({"protocolVersion": "2025-06-18"}));
    let told = told["instructions"].as_str().unwrap();
    assert!(
        told.contains("lookups/alone.toml: its script is missing"),
        "{told}"
    );
    assert!(
        told.contains("lookups/mute.toml: it has no description"),
        "{told}"
    );

    let listed = server.request("tools/list", json!({}));
    let tools = listed["tools"].as_array().unwrap();
    let find = tools.iter().find(|tool| tool["name"] == "find_word");
    assert_eq!(
        find.unwrap(),
        &json!({
            "name": "find_word",
            "description": "Find the notes that hold a word",
            "inputSchema": {
                "type": "object",
                "properties": {"word": {"type": "string", "description": "The word"}},
                "required": ["word"],
                "additionalProperties": false,
            },
        })
    );
    assert!(tools.iter().any(|tool| tool["name"] == "count_words"));
    assert!(
        tools
            .iter()
            .all(|tool| tool["name"] != "mute" && tool["name"] != "alone")
    );

    let called = server.request(
        "tools/call",
        json!({"name": "find_word", "arguments": {"word": "$(b)"}}),
    );
    assert_eq!(called["content"][0]["text"], "a $(b) lamp\n");
    assert_eq!(called["isError"], false);
    drop(server);

    let logged = repo
        .command(&["--json", "log", "--name", "mcp.script_tool_left_out"])
        .output()
        .unwrap();
    let logged = String::from_utf8(logged.stdout).unwrap();
    assert!(
        logged.contains("lookups/alone.toml") && logged.contains("lookups/mute.toml"),
        "{logged}"
    );
    let described = repo.command(&["describe", "tools"]).output().unwrap();
    let described = String::from_utf8(described.stdout).unwrap();
    assert!(
        described.contains("find_word")
            && described.contains("Left out: lookups/mute.toml: it has no description"),
        "{described}"
    );
}

#[test]
fn two_sessions_that_ask_at_once_run_a_script_once_and_an_uncommitted_edit_runs_it_again() {
    let repo = Repo::new();
    let declared = FIND.replace("\n\n", "\nreads = [\"*.txt\"]\n\n");
    let script = "echo run >> runs; sleep 1; grep -F -- \"$INPUT_WORD\" notes.txt";
    repo.tool("find_word", &declared, script);
    std::fs::write(repo.0.path().join("runs"), "").unwrap();
    for args in [
        &["add", "."][..],
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-qm",
            "first",
        ],
    ] {
        let mut git = Command::new("git");
        let ran = git.args(args).current_dir(repo.0.path()).status().unwrap();
        assert!(ran.success());
    }
    let call = json!({"name": "find_word", "arguments": {"word": "moth"}});
    let mut servers = [repo.server(), repo.server()];
    for server in &mut servers {
        server.request("initialize", json!({}));
    }
    for server in &mut servers {
        server.asks("tools/call", call.clone());
    }
    let mut answers = servers.each_mut().map(|server| {
        let mut line = String::new();
        server.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        text.to_owned()
    });
    answers.sort_by_key(String::len);
    let from_the_cache = |text: &str| {
        let last = text.lines().last().unwrap();
        last.starts_with("wf answered from its cache")
    };
    assert_eq!(answers[0], "a moth\n");
    assert!(
        answers[1].starts_with("a moth\n") && from_the_cache(&answers[1]),
        "{answers:?}"
    );
    let runs = || {
        let runs = std::fs::read_to_string(repo.0.path().join("runs")).unwrap();
        runs.lines().count()
    };
    assert_eq!(runs(), 1);

    std::fs::write(repo.0.path().join("notes.txt"), "a grey moth\n").unwrap();
    let called = servers[0].request("tools/call", call);
    assert_eq!(called["content"][0]["text"], "a grey moth\n");
    assert_eq!(runs(), 2);
}

#[test]
fn a_script_still_running_when_its_session_closes_ends_with_its_child() {
    let repo = Repo::new();
    repo.tool(
        "hangs",
        &FIND.replace("30s", "10m"),
        "sleep 600 & echo $! > child; wait",
    );
    let mut server = repo.server();
    server.request("initialize", json!({}));
    server.asks(
        "tools/call",
        json!({"name": "hangs", "arguments": {"word": "a"}}),
    );
    let written = repo.0.path().join("child");
    wait_for("the script's start", || child_in(&written).is_some());
    let child = child_in(&written).unwrap();
    assert!(runs(&child));
    drop(server.child.stdin.take());
    wait_for("the server's end", || {
        server.child.try_wait().unwrap().is_some()
    });
    wait_for("the child's end", || !runs(&child));
}
