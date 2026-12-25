#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const ONLY_TYPES_PASSED: &str =
    "Checked on these files: types. Not checked: browser tests (never run).";

const NOTHING_EVER_RAN: &str =
    "Checked on these files: nothing. Not checked: types (never run), browser tests (never run).";
const NO_CHECK_CALLED_FOR: &str = "No check was called for: no file differs from where this branch left the default branch. This does not say that any check passed.";

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        git(&world.repo(), &["init", "-q", "-b", "main"]);
        world.writes("one", "first\n");
        git(&world.repo(), &["add", "."]);
        git(&world.repo(), &["commit", "-q", "-m", "first"]);
        let made = world.command(&["job", "sweep"]).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn writes(&self, name: &str, text: &str) {
        std::fs::write(self.repo().join(name), text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.state_dir())
            .env("HOOK_CHECKED_LINE", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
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

    fn answer_of(&self, mut hook: Command, event: &str, fields: &Value) -> Option<Value> {
        let mut input = json!({"session_id": "s1", "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let Output {
            status,
            stdout,
            stderr,
        } = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&stderr);
        assert!(status.success() && stderr.is_empty(), "{stderr}");
        assert_eq!(self.failures(), Vec::<String>::new());
        (!stdout.is_empty()).then(|| serde_json::from_slice(&stdout).unwrap())
    }

    fn hook(&self, event: &str, fields: &Value) -> Option<Value> {
        self.answer_of(self.command(&["hook", "claude-code"]), event, fields)
    }

    fn prompt(&self) {
        self.prompt_reading("go");
    }

    fn a_background_task_ends(&self) {
        self.prompt_reading("<task-notification>\n<task-id>1</task-id>\n</task-notification>");
    }

    fn prompt_reading(&self, text: &str) {
        assert_eq!(
            self.hook("UserPromptSubmit", &json!({"prompt": text})),
            None
        );
    }

    fn ran(&self, tool: &str) {
        let call = json!({"tool_name": tool, "tool_input": {}});
        assert_eq!(self.hook("PostToolUse", &call), None);
    }

    fn edits(&self, name: &str, text: &str) {
        self.writes(name, text);
        self.ran("Edit");
    }

    fn stop(&self) -> Option<Value> {
        self.hook("Stop", &json!({"stop_hook_active": false}))
    }

    fn sql(&self, database: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.state_dir().join(database)).unwrap()
    }

    fn failures(&self) -> Vec<String> {
        self.sql("log.db")
            .prepare("SELECT name || ' ' || fields FROM event WHERE name IN ('hook.failed', 'hook.panicked', 'hook.over_time')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn passes(&self, check: &str) {
        let index = self.dir.path().join("index");
        let with_an_index_of_its_own = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(self.repo())
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        with_an_index_of_its_own(&["add", "-A"]);
        let tree = with_an_index_of_its_own(&["write-tree"]);
        let sql = self.sql("state.db");
        let spec = json!({
            "command": [check], "dir": self.repo(), "output": self.state_dir().join("output"),
            "memory_max": null, "stop_timeout": "PT10S", "env_names": [],
        });
        sql.execute(
            "INSERT INTO job (name, tag, state, spec, launched_at, ended_at, ending)
             VALUES (?1, ?4, 'exited', ?2, 0, 5, ?3)",
            rusqlite::params![
                format!("{check}-{tree}"),
                spec.to_string(),
                json!({"how": "exited", "code": 0}).to_string(),
                format!("o{tree}.j0.r1.l60000")
            ],
        )
        .unwrap();
        sql.execute(
            "INSERT INTO owner_check_run
               (job, session, check_name, command, time_limit_ms, started_on, verdict, ended_on)
             VALUES (?1, 's1', ?2, ?3, 60000, ?4, 'pass', ?4)",
            rusqlite::params![
                sql.last_insert_rowid(),
                check,
                json!([check]).to_string(),
                tree
            ],
        )
        .unwrap();
    }
}

fn only_the_person_sees(line: &str) -> Option<Value> {
    Some(json!({ "systemMessage": line }))
}

#[test]
fn a_stop_after_an_edit_tells_the_person_alone_what_passed_and_what_never_ran_and_tells_it_once() {
    let world = World::new();
    world.prompt();
    world.edits("one", "second\n");
    world.passes("types");
    assert_eq!(world.stop(), only_the_person_sees(ONLY_TYPES_PASSED));
    assert_eq!(world.stop(), None);
    world.prompt();
    world.ran("Bash");
    assert_eq!(world.stop(), None);

    world.edits("one", "third\n");
    let stale = "Checked on these files: nothing. Not checked: types (last ran on earlier files), browser tests (never run).";
    assert_eq!(world.stop(), only_the_person_sees(stale));
    world.passes("types");
    assert_eq!(
        world.stop(),
        only_the_person_sees(ONLY_TYPES_PASSED),
        "a check that ran since makes the line shown before wrong, so the person gets the new one"
    );
    assert_eq!(world.stop(), None);
}

#[test]
fn a_notice_that_a_background_task_ended_is_not_the_persons_message() {
    let world = World::new();
    world.prompt();
    world.edits("one", "second\n");
    assert_eq!(world.stop(), only_the_person_sees(NOTHING_EVER_RAN));
    world.passes("types");
    world.a_background_task_ends();
    assert_eq!(world.stop(), only_the_person_sees(ONLY_TYPES_PASSED));
    world.a_background_task_ends();
    assert_eq!(world.stop(), None);
}

#[test]
fn an_edit_made_in_the_background_after_a_stop_is_told_once_its_notice_came() {
    let world = World::new();
    world.prompt();
    world.ran("Agent");
    assert_eq!(world.stop(), None);
    world.edits("one", "second\n");
    world.a_background_task_ends();
    assert_eq!(world.stop(), only_the_person_sees(NOTHING_EVER_RAN));
    assert_eq!(world.stop(), None);
}

#[test]
fn a_change_committed_on_the_default_branch_is_told_as_one_no_check_was_called_for() {
    let world = World::new();
    world.prompt();
    world.edits("one", "second\n");
    git(&world.repo(), &["commit", "-q", "-a", "-m", "second"]);
    world.ran("Bash");
    assert_eq!(world.stop(), only_the_person_sees(NO_CHECK_CALLED_FOR));
    assert_eq!(world.stop(), None);
    world.prompt();
    world.ran("Bash");
    assert_eq!(world.stop(), None, "nothing changed since this message");
}

#[test]
fn a_session_that_changed_nothing_shows_nothing() {
    let world = World::new();
    world.writes("one", "changed before the prompt\n");
    world.prompt();
    assert_eq!(world.stop(), None);
    world.ran("Bash");
    assert_eq!(world.stop(), None, "the command wrote nothing");

    world.prompt();
    world.writes("one", "changed by the person\n");
    world.ran("Read");
    assert_eq!(world.stop(), None);

    world.prompt();
    world.edits("one", "tried\n");
    world.edits("one", "changed by the person\n");
    assert_eq!(world.stop(), None, "the edit was taken back");
}

#[test]
fn a_lanes_session_has_no_person_to_tell() {
    let world = World::new();
    let hook = |event: &str, fields: &Value| {
        let mut hook = world.command(&["hook", "claude-code"]);
        hook.env("WF_UNIT", "7")
            .env("WF_ATTEMPT", "1")
            .env("WF_EFFECT", "2");
        world.answer_of(hook, event, fields)
    };
    assert_eq!(hook("UserPromptSubmit", &json!({"prompt": "go"})), None);
    world.writes("one", "second\n");
    let call = json!({"tool_name": "Edit", "tool_input": {}});
    assert_eq!(hook("PostToolUse", &call), None);
    assert_eq!(hook("Stop", &json!({})), None);
}

#[test]
fn installing_says_once_where_the_line_shows_and_only_if_the_factory_has_it() {
    let world = World::new();
    let installs = |has_the_line: bool| {
        let mut command = world.command(&["mcp", "--install"]);
        if !has_the_line {
            command.env_remove("HOOK_CHECKED_LINE");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let says = "what was checked when a session stops appears in claude-code, codex, copilot and gemini only";
    std::fs::create_dir_all(world.repo().join("examples/hook-factory")).unwrap();
    world.writes("examples/hook-factory/Cargo.toml", "");
    assert_eq!(installs(true).matches(says).count(), 1);
    assert_eq!(installs(false).matches(says).count(), 0);
}
