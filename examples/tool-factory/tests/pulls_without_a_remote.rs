#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const NOTES: &str = "notes.txt";
const FIRST: &str = "two\n\n\n\n\n\n\n\n\nlast\n";
const LAST_TWO: &str = "two\n\n\n\n\n\n\n\n\ntwo\n";
const WORKER: &str = r#"set -e
pr start --title "Say hello" > "$SAYS/started"
printf 'hello\n' > hello.txt
git add hello.txt
git commit -q -m "Say hello"
"$FACTORY" run-check has_notes > "$SAYS/checked"
pr change > "$SAYS/changed"
pr open --title "Say hello" --section "What changed=A greeting" --section "Why=To be kind" --section "How to try it=Read it" > "$SAYS/opened"
pr show > "$SAYS/shown"
pr merge > "$SAYS/merged"
"#;

struct World {
    dir: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim_end().to_owned()
}

fn said(ran: &Output) -> String {
    String::from_utf8([ran.stdout.as_slice(), ran.stderr.as_slice()].concat()).unwrap()
}

impl World {
    fn new(notes: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.root()).unwrap();
        let programs = world.dir.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        os::write_program(
            programs.join("gh"),
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho 'no gh here' >&2\nexit 1\n",
                world.gh_calls().display()
            ),
        )
        .unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["config", "user.name", "ada"]);
        world.git(&["config", "user.email", "ada@example.com"]);
        std::fs::write(world.root().join(".git/info/exclude"), ".wf\n").unwrap();
        world.commits(NOTES, notes);
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repository")
    }

    fn gh_calls(&self) -> PathBuf {
        self.dir.path().join("gh-calls")
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.root(), args)
    }

    fn commits(&self, file: &str, text: &str) {
        std::fs::write(self.root().join(file), text).unwrap();
        self.git(&["add", file]);
        self.git(&["commit", "-q", "-m", "Change a file"]);
    }

    fn set(&self, mut command: Command) -> Command {
        let path = std::env::var("PATH").unwrap();
        let programs = self.dir.path().join("programs");
        command
            .current_dir(self.root())
            .env("PATH", format!("{}:{path}", programs.display()))
            .env(lane::GITHUB_FILE_ENV, self.dir.path().join("github.json"))
            .env("TOOL_FACTORY_PULLS", "1")
            .env("TOOL_FACTORY_MERGES", "1");
        for name in [
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_THREAD_ID",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn factory(&self, args: &[&str]) -> Output {
        let mut command = self.set(command_in_world(FACTORY, self.dir.path()));
        command.args(args).output().unwrap()
    }

    fn opens(&self) {
        let ran = self.factory(&[
            "pr",
            "open",
            "--title",
            "Change the notes",
            "--section",
            "What changed=The notes",
            "--section",
            "Why=To test",
            "--section",
            "How to try it=Read them",
        ]);
        assert!(ran.status.success(), "{}", said(&ran));
    }

    fn calls_the_tool(&self, arguments: &Value) -> Value {
        let mut server = self
            .set(command_in_world(FACTORY, self.dir.path()))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let params = json!({"name": "pr", "arguments": arguments});
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{asked}").unwrap();
        let mut answer = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut answer)
            .unwrap();
        drop(stdin);
        let ended = server.wait_with_output().unwrap();
        let reply: Value =
            serde_json::from_str(&answer).unwrap_or_else(|_| panic!("{answer:?} {ended:?}"));
        reply["result"].clone()
    }

    fn started_no_gh(&self) {
        let calls = std::fs::read_to_string(self.gh_calls());
        assert!(calls.is_err(), "{calls:?}");
    }
}

#[test]
fn a_scripted_session_goes_from_start_to_merged_without_a_remote_or_gh() {
    let world = World::new("two\n");
    let script = format!("pr() {{ \"$FACTORY\" pr \"$@\"; }}\n{WORKER}");
    let mut worker = world.set(command_in_world("sh", world.dir.path()));
    let ran = worker
        .args(["-c", &script])
        .env("FACTORY", FACTORY)
        .env("SAYS", world.dir.path())
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", said(&ran));
    let told = |file: &str| std::fs::read_to_string(world.dir.path().join(file)).unwrap();
    assert!(
        told("shown").contains("nothing found keeps it from merging into main"),
        "{}",
        told("shown")
    );
    assert!(
        told("shown").contains("`has_notes`: passed"),
        "{}",
        told("shown")
    );
    let merged = told("merged");
    let tip = world.git(&["rev-parse", "main"]);
    assert!(merged.contains(&format!("{tip} is on main")), "{merged}");
    assert!(merged.contains("has_notes"), "{merged}");
    assert_eq!(world.git(&["show", "main:hello.txt"]), "hello");
    let message = world.git(&["log", "-1", "--format=%B", "main"]);
    assert!(message.contains("Say hello") && message.contains("A greeting"));
    assert!(!message.contains("wf:"), "{message}");
    let waited = world.factory(&["pr", "wait", "--for", "0s"]);
    assert!(said(&waited).contains("call merge"), "{}", said(&waited));
    assert!(!waited.status.success());
    world.started_no_gh();
}

#[test]
fn a_change_whose_check_passes_alone_and_fails_once_merged_leaves_the_base_as_it_was() {
    let world = World::new(LAST_TWO);
    world.git(&["switch", "-q", "-c", "first-goes"]);
    world.commits(NOTES, &LAST_TWO.replacen("two", "gone", 1));
    let alone = world.factory(&["run-check", "has_notes"]);
    assert!(alone.status.success(), "{}", said(&alone));
    world.opens();
    world.git(&["switch", "-q", "main"]);
    world.commits(NOTES, FIRST);
    let base = world.git(&["rev-parse", "main"]);
    world.git(&["switch", "-q", "first-goes"]);

    let by_tool = world.calls_the_tool(&json!({"verb": "merge"}));
    assert_eq!(by_tool["isError"], true, "{by_tool}");
    let why = by_tool["content"][0]["text"].as_str().unwrap();
    assert!(why.contains("main is as it was"), "{why}");
    assert!(why.contains("has_notes"), "{why}");
    assert_eq!(world.git(&["rev-parse", "main"]), base);

    world.commits(NOTES, &LAST_TWO.replacen("two", "two again", 1));
    world.opens();
    let mended = world.calls_the_tool(&json!({"verb": "merge"}));
    assert_eq!(mended["isError"], false, "{mended}");
    assert_ne!(world.git(&["rev-parse", "main"]), base);
    world.started_no_gh();
}
