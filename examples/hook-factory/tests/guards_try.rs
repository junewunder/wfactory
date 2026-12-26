#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

struct Call {
    tool: &'static str,
    input: Value,
    failed: Option<bool>,
}

fn ran(command: &str, failed: Option<bool>) -> Call {
    Call {
        tool: "Bash",
        input: json!({ "command": command }),
        failed,
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.root()).unwrap();
        let made = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.root())
            .status()
            .unwrap();
        assert!(made.success());
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn transcripts(&self) -> PathBuf {
        let name = self
            .root()
            .to_string_lossy()
            .replace(|letter: char| !letter.is_ascii_alphanumeric(), "-");
        self.dir.path().join("config/projects").join(name)
    }

    fn session(&self, name: &str, calls: &[Call]) {
        let file = self.transcripts().join(format!("{name}.jsonl"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut text = String::new();
        for (n, call) in calls.iter().enumerate() {
            let id = format!("{name}-{n}");
            let head = |mut line: Value| {
                line["uuid"] = json!(id);
                line["sessionId"] = json!(name);
                line["cwd"] = json!(self.root());
                line["timestamp"] = json!(format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60));
                format!("{line}\n")
            };
            text += &head(json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": id, "name": call.tool, "input": call.input}
            ]}}));
            if let Some(failed) = call.failed {
                text += &head(json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": "said"}
                ]}}));
            }
        }
        std::fs::write(file, text).unwrap();
    }

    fn tries(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path())
            .args(["guard", "try"])
            .args(args)
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOOK_GUARDS", "1")
            .env_remove("WF_UNIT")
            .output()
            .unwrap()
    }

    fn tried(&self, guard: &str) -> Value {
        let output = self.tries(&[guard, "--json"]);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn files_in(top: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(top).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_in(&path));
        } else {
            let bytes = std::fs::read(&path).unwrap();
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

#[test]
fn the_calls_that_run_a_command_count_and_those_that_quote_it_do_not() {
    let world = World::new();
    world.session(
        "one",
        &[
            ran("cd office && shred --all", Some(false)),
            ran("echo 'shred --all'", Some(false)),
            ran("cat > notes <<'EOF'\nshred --all\nEOF", Some(false)),
            ran("git commit -m 'Never shred --all'", Some(false)),
            ran("bash -c 'shred --all'", Some(true)),
            ran("shred --all; touch ran", None),
        ],
    );
    let before = [world.root(), world.transcripts()].map(|top| files_in(&top));
    let tried = world.tried("no-shred");
    assert_eq!(
        tried["would_have_stopped"],
        json!({"calls": 3, "sessions": 1, "succeeded": 1, "failed": 1, "end_not_recorded": 1})
    );
    assert_eq!(tried["calls"], 6);
    assert_eq!(
        [world.root(), world.transcripts()].map(|top| files_in(&top)),
        before,
        "it ran a recorded command or changed a file"
    );
    let log = rusqlite::Connection::open(world.dir.path().join("state/log.db")).unwrap();
    let fired: i64 = log
        .query_row(
            "SELECT count(*) FROM event WHERE name = 'guard.fired'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(fired, 0);
}

#[test]
fn a_session_that_loops_is_one_session_and_gives_one_example() {
    let world = World::new();
    let looping: Vec<Call> = (0..50)
        .map(|n| ran(&format!("shred --all {n}"), Some(false)))
        .collect();
    world.session("looping", &looping);
    world.session("other", &[ran("shred --all drafts", Some(true))]);
    world.session("quiet", &[ran("ls", Some(false))]);
    let tried = world.tried("no-shred");
    let stopped = &tried["would_have_stopped"];
    assert_eq!(
        (&stopped["calls"], &stopped["sessions"]),
        (&json!(51), &json!(2))
    );
    assert_eq!(tried["sessions_opened"], 3);
    let mut examples: Vec<&str> = tried["examples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|example| example["session"].as_str().unwrap())
        .collect();
    examples.sort_unstable();
    assert_eq!(examples, ["looping", "other"]);
}

#[test]
fn lines_it_cannot_read_and_calls_the_guard_fails_on_are_counted() {
    let world = World::new();
    world.session("broken", &[ran("print draft", None), ran("jam", None)]);
    let file = world.transcripts().join("broken.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text += "{\"type\": \"assistant\", \"mess\nnot json\n";
    std::fs::write(&file, text).unwrap();
    let tried = world.tried("jams");
    assert_eq!(tried["broken_lines"], 2);
    assert_eq!(tried["would_have_stopped"]["calls"], 1);
    assert_eq!(tried["guard_failed_on"], 1);
    let shown = String::from_utf8(world.tries(&["jams"]).stdout).unwrap();
    assert!(
        shown.contains("2 lines of transcripts could not be read"),
        "{shown}"
    );
}

#[test]
fn a_case_holds_a_stopped_call_in_words_known_to_be_public() {
    let world = World::new();
    world.session(
        "edits",
        &[
            edits(&world.root().join("src/a.rs")),
            edits(&world.root().join("generated/a.rs")),
        ],
    );
    let case = world.dir.path().join("case");
    let written = world.tries(&["generated", "--case", case.to_str().unwrap()]);
    assert!(written.status.success(), "{written:?}");
    assert_eq!(
        std::fs::read_to_string(&case).unwrap(),
        "Example::edits(\"generated/a.rs\")\n"
    );
    let again = world.tries(&["generated", "--case", case.to_str().unwrap()]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("is already there"));

    world.session("shreds", &[ran("shred --all acme", None)]);
    let hidden = world.dir.path().join("hidden");
    let refused = world.tries(&["no-shred", "--case", hidden.to_str().unwrap()]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("with only their public words"),
        "{refused:?}"
    );
    assert!(!hidden.exists());
}

#[test]
fn a_guard_that_is_not_declared_is_refused_with_the_names_of_those_that_are() {
    let refused = World::new().tries(&["no-shed"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("no-shred, reaches-into-wf, generated, jams"),
        "{refused:?}"
    );
}

fn edits(file: &Path) -> Call {
    Call {
        tool: "Edit",
        input: json!({"file_path": file, "new_string": "acme"}),
        failed: Some(false),
    }
}

#[test]
fn an_edit_in_a_worktree_removed_since_is_judged_there_or_counted_as_not_known() {
    let world = World::new();
    let root = world.root();
    std::fs::create_dir_all(root.join("src/generated")).unwrap();
    std::fs::write(root.join("src/generated/a.rs"), "").unwrap();
    for args in [
        &["add", "."][..],
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-qm",
            "a",
        ],
    ] {
        let done = Command::new("git")
            .args(args)
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(done.success());
    }
    world.session(
        "removed",
        &[
            edits(&root.join("src/generated/a.rs")),
            edits(&root.join(".claude/worktrees/x/generated/a.rs")),
            edits(&root.join("trees/y/generated/a.rs")),
        ],
    );
    let case = world.dir.path().join("case");
    let tried = world.tries(&["generated", "--json", "--case", case.to_str().unwrap()]);
    assert!(tried.status.success(), "{tried:?}");
    let tried: Value = serde_json::from_slice(&tried.stdout).unwrap();
    assert_eq!(tried["would_have_stopped"]["calls"], 1, "{tried}");
    assert_eq!(
        tried["depends_on_which_folders_were_checkouts"]["calls"], 1,
        "{tried}"
    );
    assert_eq!(
        std::fs::read_to_string(&case).unwrap(),
        "Example::edits(\"generated/a.rs\")\n"
    );
    let shown = String::from_utf8(world.tries(&["generated"]).stdout).unwrap();
    assert!(
        shown.contains(
            "depends on which folders were checkouts then, which is not recorded: 1 calls"
        ),
        "{shown}"
    );
}

fn logged_edits(world: &World, edits: impl IntoIterator<Item = (i64, Value)>) {
    let state = world.dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, || {
        for (unit, edit) in edits {
            let input = edit.to_string();
            tracing::debug!(
                name: "session.tool",
                unit, attempt = 1, session = "took-two", n = 0, tool = "Edit", input,
                "session.tool"
            );
        }
    });
    drop(guard);
}

#[test]
fn a_certain_stop_outweighs_an_unknown_checkout_in_either_file_order() {
    let unknown = "crates/new/generated/a.rs";
    let stopped = "generated/b.rs";
    for files in [[unknown, stopped], [stopped, unknown]] {
        let world = World::new();
        let tree = world.root().join(".wf/work/unit-3-a1");
        let changes = files.map(|path| json!({ "path": tree.join(path) }));
        logged_edits(&world, [(3, json!(changes))]);
        let case = world.dir.path().join("case");
        let output = world.tries(&["generated", "--json", "--case", case.to_str().unwrap()]);
        let tried: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            tried["would_have_stopped"]["calls"], 1,
            "judge every file in {files:?}: {tried}"
        );
        assert_eq!(tried["depends_on_which_folders_were_checkouts"]["calls"], 0);
        assert_eq!(tried["examples"][0]["call"], json!(tree.join(stopped)));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::fs::read_to_string(case).unwrap(),
            "Example::edits(\"generated/b.rs\")\n"
        );
    }
}

#[test]
fn a_session_that_took_two_units_is_judged_in_the_work_tree_of_each() {
    let world = World::new();
    logged_edits(
        &world,
        [3, 4].map(|unit| {
            let file = world
                .root()
                .join(format!(".wf/work/unit-{unit}-a1/generated/a.rs"));
            (unit, json!({ "file_path": file }))
        }),
    );
    let tried = world.tried("generated");
    let stopped = &tried["would_have_stopped"];
    assert_eq!(
        (&stopped["calls"], &stopped["sessions"]),
        (&json!(2), &json!(1)),
        "{tried}"
    );
}
