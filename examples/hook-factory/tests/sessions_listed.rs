#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const FOLDS: &str = "fold the crane";
const STAPLES: &str = "staple the paper";
const BINDS: &str = "bind the book";
const LOST: &str = "lose the map";
const SECRET: &str = "quartz-verbena-81723";

struct World {
    dir: tempfile::TempDir,
}

fn sh(folder: &Path, script: &str) {
    let ran = command_in_world("sh", folder)
        .args(["-ec", script])
        .current_dir(folder)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["repo", "config/projects/a-project"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        sh(
            &world.at("repo"),
            "git init -q -b main; echo .env > .gitignore; echo KEY=quartz-verbena-81723 > .env; echo a > a; git add .; git commit -qm first; git worktree add -q -b side ../side",
        );
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("CODEX_HOME", self.at("codex"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in [
            "HOOK_HANDLERS",
            "T3CODE_THREAD_ID",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn hook_of(&self, process: u32, app: &str, session: &str, tree: &str, fields: Value) {
        let mut input = json!({"session_id": session, "cwd": self.at(tree)});
        let fields = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(fields);
        let mut child = self
            .command(&["hook", app])
            .current_dir(self.at(tree))
            .env("CLAUDE_PID", process.to_string())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn hook(&self, session: &str, tree: &str, fields: Value) {
        self.hook_of(std::process::id(), "claude-code", session, tree, fields);
    }

    fn starts(&self, session: &str, tree: &str) {
        let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
        self.hook(session, tree, start);
    }

    fn runs(&self, session: &str, tree: &str, script: &str) {
        let call = |event: &str| json!({"hook_event_name": event, "tool_name": "Bash", "tool_use_id": script, "tool_input": {"command": script}, "tool_response": {}});
        self.hook(session, tree, call("PreToolUse"));
        sh(&self.at(tree), script);
        self.hook(session, tree, call("PostToolUse"));
    }

    fn transcript(&self, session: &str) -> PathBuf {
        self.at("config/projects/a-project")
            .join(format!("{session}.jsonl"))
    }

    fn types(&self, session: &str, lines: &[(Value, &str)]) {
        let lines: Vec<String> = lines
            .iter()
            .map(|(more, text)| {
                let mut line = json!({
                    "type": "user", "uuid": text, "sessionId": session, "entrypoint": "cli",
                    "timestamp": "2026-01-01T00:00:00Z", "message": {"content": text},
                });
                line.as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                format!("{line}\n")
            })
            .collect();
        std::fs::write(self.transcript(session), lines.concat()).unwrap();
    }

    fn asks(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn lines(&self, args: &[&str]) -> Vec<String> {
        self.asks(args).lines().map(str::to_owned).collect()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.asks(args)).unwrap()
    }

    fn state(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.at("state/state.db")).unwrap()
    }

    fn records(&self) -> Vec<String> {
        self.state()
            .prepare(
                "SELECT json_array(id, state, seen_at, ended_at, checkout) FROM opened_session",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn dies_without_a_goodbye(&self, session: &str) {
        let mut process = Command::new("sleep").arg("300").spawn().unwrap();
        let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
        self.hook_of(process.id(), "claude-code", session, "repo", start);
        process.kill().unwrap();
        process.wait().unwrap();
    }
}

fn has(line: &str, parts: &[&str]) {
    for part in parts {
        assert!(line.contains(part), "no {part:?} in {line:?}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn each_open_session_is_one_line_beside_those_of_its_work_tree() {
    let world = World::new();
    for (session, tree, asked) in [
        ("one", "repo", FOLDS),
        ("two", "side", BINDS),
        ("three", "repo", STAPLES),
    ] {
        world.starts(session, tree);
        world.types(session, &[(json!({}), asked)]);
    }
    world.dies_without_a_goodbye("gone");
    world.types("gone", &[(json!({}), LOST)]);
    world.runs("one", "repo", "echo b > b; echo c > c; echo d > d");
    world.runs("one", "repo", "git add b; git commit -qm b");
    world.runs("three", "repo", "echo more >> b");

    let before = world.records();
    let lines = world.lines(&["sessions"]);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    let repo = format!("{} on main", world.at("repo").display());
    let side = format!("{} on side", world.at("side").display());
    let line_of = |asked: &str| lines.iter().find(|line| line.contains(asked)).unwrap();
    let active = "active just now";
    has(
        line_of(FOLDS),
        &["claude-code", &repo, active, "2 files uncommitted"],
    );
    has(
        line_of(STAPLES),
        &["claude-code", &repo, active, "1 file uncommitted"],
    );
    has(
        line_of(BINDS),
        &["claude-code", &side, active, "0 files uncommitted"],
    );
    assert!(lines[2].contains(BINDS), "{lines:#?}");
    assert_eq!(world.records(), before);

    world.hook(
        "two",
        "side",
        json!({"hook_event_name": "SessionEnd", "reason": "exit"}),
    );
    let every = world.lines(&["sessions", "--all"]);
    assert_eq!(every.len(), 4, "{every:#?}");
    assert!(
        every[0].contains(&repo) && every[1].contains(&repo),
        "{every:#?}"
    );
    has(&every[2], &[BINDS, "ended just now"]);
    has(&every[3], &[LOST, "gone, last active just now"]);

    for log in ["log.db", "log.db-wal"] {
        let log = std::fs::read(world.at("state").join(log)).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        for asked in [FOLDS, STAPLES, BINDS, LOST] {
            assert!(!log.contains(asked), "the log holds {asked:?}");
        }
    }
}

#[test]
fn the_request_is_what_the_person_typed_and_not_known_when_no_transcript_tells() {
    let world = World::new();
    for session in ["typed", "skill", "secret", "missing", "unreadable"] {
        world.starts(session, "repo");
    }
    let long = format!(
        "{FOLDS}\n\u{1b}[31mwith {SECRET} {}",
        "and care ".repeat(20)
    );
    world.types(
        "typed",
        &[
            (json!({"isMeta": true}), "Caveat: put here by the app"),
            (json!({}), "<command-name>/model</command-name>"),
            (
                json!({}),
                "<system-reminder>\nput here by a hook\n</system-reminder>\nsharpen the knife",
            ),
            (json!({}), "and then rest"),
        ],
    );
    world.types(
        "skill",
        &[
            (
                json!({}),
                "<command-message>tidy</command-message>\n<command-name>/tidy</command-name>\n<command-args>the shed</command-args>",
            ),
            (json!({"isMeta": true}), "The text of the skill"),
        ],
    );
    world.types("secret", &[(json!({}), &long)]);
    std::fs::create_dir(world.transcript("unreadable")).unwrap();
    world.hook_of(
        std::process::id(),
        "cursor",
        "elsewhere",
        "repo",
        json!({"hook_event_name": "sessionStart", "conversation_id": "elsewhere", "workspace_roots": [world.at("repo")]}),
    );

    let told = world.json(&["--json", "sessions"]);
    let sessions = told["sessions"].as_array().unwrap();
    let request = |id: &str| {
        let found = sessions.iter().find(|session| session["session"] == id);
        found.unwrap_or_else(|| panic!("no {id} in {told:#}"))["request"].clone()
    };
    assert_eq!(request("typed"), "sharpen the knife");
    assert_eq!(request("skill"), "/tidy the shed");
    for unknown in ["missing", "unreadable", "elsewhere"] {
        assert_eq!(request(unknown), Value::Null, "{unknown}");
    }
    let shown = request("secret");
    let shown = shown.as_str().unwrap();
    has(shown, &[FOLDS, "with (hidden)", "…"]);
    assert!(!shown.contains(['\n', '\u{1b}']), "{shown:?}");
    let lines = world.lines(&["sessions"]);
    let not_known = lines
        .iter()
        .filter(|line| line.starts_with("request not known"));
    assert_eq!(not_known.count(), 3, "{lines:#?}");
}

#[test]
fn a_session_of_an_app_that_names_no_process_is_open_for_an_hour_after_it_was_seen() {
    let world = World::new();
    let start = json!({"hook_event_name": "sessionStart", "conversation_id": "drawn", "workspace_roots": [world.at("repo")]});
    world.hook_of(std::process::id(), "cursor", "drawn", "repo", start);
    assert_eq!(
        world.json(&["--json", "sessions"])["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    world
        .state()
        .execute("UPDATE opened_session SET seen_at = seen_at - 3600000", [])
        .unwrap();
    assert_eq!(
        world.lines(&["sessions"]),
        ["no session is open in this repository"]
    );
}

#[test]
fn the_sessions_of_lanes_are_one_closing_line_with_the_command_that_shows_them() {
    let world = World::new();
    world.starts("one", "repo");
    let spec = json!({
        "command": ["sleep", "300"], "dir": world.at("repo"), "output": world.at("output"),
        "memory_max": null, "stop_timeout": "PT10S", "env_names": [], "runner": "another",
    });
    let state = world.state();
    state
        .execute_batch("INSERT INTO unit (id, title, state, attempt, created_at, holder, lease_until) VALUES (1, 'Fold', 'claimed', 1, 0, 'lane-0', 1), (2, 'Bind', 'claimed', 1, 0, 'lane-1', 1)")
        .unwrap();
    for unit in [1, 2] {
        state
            .execute("INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'session', '{}', 0)", [unit])
            .unwrap();
        state
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at) VALUES (?1, ?2, 'running', ?3, 0)",
                rusqlite::params![format!("wf-test-{unit}"), format!("t{unit}.a1.s0"), spec.to_string()],
            )
            .unwrap();
    }
    let lines = world.lines(&["sessions"]);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert!(
        lines[1].starts_with("2 sessions of lanes at work: "),
        "{lines:#?}"
    );
    assert!(lines[1].ends_with("hook-factory status"), "{lines:#?}");
}

#[test]
fn without_a_state_it_says_where_it_looked() {
    let world = World::new();
    let output = world.command(&["sessions"]).output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    has(
        &said,
        &[
            "there is no factory state in",
            &world.at("state").display().to_string(),
        ],
    );
    assert!(!world.at("state/state.db").exists());
}

#[test]
fn a_state_of_another_build_is_left_as_it_is_and_the_refusal_says_what_to_do() {
    let world = World::new();
    world.starts("one", "repo");
    let state = world.state();
    let version = || -> i64 {
        state
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    };
    let earlier = version() - 1;
    state.pragma_update(None, "user_version", earlier).unwrap();
    let output = world.command(&["sessions"]).output().unwrap();
    assert!(!output.status.success());
    has(
        &String::from_utf8(output.stderr).unwrap(),
        &["in the form of another build", "tracker list"],
    );
    assert_eq!(version(), earlier);
}
