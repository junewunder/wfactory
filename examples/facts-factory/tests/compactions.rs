#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

const START: &str = "2026-01-01T09:00:00Z";
const EVER: [&str; 2] = ["--since", "36500d"];
const RUN_CHECK: &str = "mcp__wf__run_check";
const REFUSED: &str = "The user doesn't want to proceed with this tool use.";

struct World {
    dir: tempfile::TempDir,
}

#[derive(Default)]
struct Told {
    lines: Vec<Value>,
}

fn at(second: usize) -> String {
    let start: wf::Timestamp = START.parse().unwrap();
    (start + wf::SignedDuration::from_secs(i64::try_from(second).unwrap())).to_string()
}

impl Told {
    fn new() -> Told {
        Told::default()
    }

    fn line(mut self, mut line: Value) -> Told {
        line["timestamp"] = json!(at(self.lines.len() * 10));
        self.lines.push(line);
        self
    }

    fn later(mut self, lines: usize) -> Told {
        for _ in 0..lines {
            self = self.line(json!({"type": "user", "message": {"content": "go on"}}));
        }
        self
    }

    fn answered(self, tool: &str, input: &Value, failed: bool, said: &str) -> Told {
        let id = format!("call-{}", self.lines.len());
        self.line(json!({"type": "assistant", "message": {
            "id": id, "model": "a-model", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
        }}))
        .line(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
        ]}}))
    }

    fn calls(self, tool: &str, input: &Value) -> Told {
        self.answered(tool, input, false, "out")
    }

    fn reads(self, file: &str) -> Told {
        self.calls("Read", &json!({"file_path": file}))
    }

    fn edits(self, file: &str) -> Told {
        self.calls("Edit", &json!({"file_path": file}))
    }

    fn runs(self, command: &str) -> Told {
        self.calls("Bash", &json!({"command": command}))
    }

    fn compacted(self, before: u64, after: u64) -> Told {
        self.line(json!({
            "type": "system", "subtype": "compact_boundary",
            "compactMetadata": {"trigger": "auto", "preTokens": before, "postTokens": after}
        }))
        .line(json!({
            "type": "user", "isCompactSummary": true, "message": {"content": "what went before"}
        }))
    }

    fn compacted_with_only_the_tokens_before(self, before: u64) -> Told {
        self.line(json!({
            "type": "system", "subtype": "compact_boundary",
            "compactMetadata": {"trigger": "auto", "preTokens": before}
        }))
    }

    fn compacts(self) -> Told {
        self.compacted(1000, 100)
    }

    fn copied(mut self) -> Told {
        for line in &mut self.lines {
            line["forkedFrom"] = json!({"sessionId": "another"});
        }
        self
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [world.root(), world.at("state"), world.projects()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.root())
            .status()
            .unwrap();
        assert!(init.success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn projects(&self) -> PathBuf {
        self.at("claude")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn write(&self, file: &Path, session: &str, subagent: Option<&str>, told: Told) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lines: Vec<String> = told
            .lines
            .into_iter()
            .enumerate()
            .map(|(n, mut line)| {
                line["uuid"] = json!(format!("{session}-{subagent:?}-{n}"));
                line["sessionId"] = json!(session);
                line["entrypoint"] = json!("cli");
                line["cwd"] = json!(self.root());
                if let Some(subagent) = subagent {
                    line["isSidechain"] = json!(true);
                    line["agentId"] = json!(subagent);
                }
                format!("{line}\n")
            })
            .collect();
        std::fs::write(file, lines.concat()).unwrap();
    }

    fn session(&self, session: &str, told: Told) {
        let file = self.projects().join(format!("{session}.jsonl"));
        self.write(&file, session, None, told);
    }

    fn subagent(&self, session: &str, told: Told) {
        let folder = self.projects().join(session).join("subagents");
        self.write(&folder.join("agent-a1.jsonl"), session, Some("a1"), told);
    }

    fn prints(&self, asked: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(["facts", "compactions"])
            .args(asked)
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.at("state"))
            .env(lane::CONFIG_DIR_VAR, self.at("claude"))
            .env("CODEX_HOME", self.at("codex"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{asked:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn shows(&self) -> Value {
        serde_json::from_str(&self.prints(&[&EVER[..], &["--json"]].concat())).unwrap()
    }

    fn of_one(&self, told: Told) -> Value {
        self.session("one", told);
        self.shows()["sessions"][0].clone()
    }
}

fn reads(of: &Value) -> (u64, u64) {
    let count = |name: &str| of[name].as_u64().unwrap();
    (count("reads_since"), count("reads_again"))
}

fn checks(of: &Value) -> (u64, u64) {
    let count = |name: &str| of[name].as_u64().unwrap();
    (count("checks_since"), count("checks_again"))
}

fn files(of: &Value) -> Vec<(&str, u64, u64)> {
    let files = of["files"].as_array().unwrap().iter();
    files
        .map(|read| {
            (
                read["file"].as_str().unwrap(),
                read["sessions"].as_u64().unwrap(),
                read["reads"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_file_read_before_and_after_a_compaction_is_read_again_unless_it_was_edited_in_between() {
    let world = World::new();
    let told = Told::new()
        .reads("same.rs")
        .reads("edited-before.rs")
        .reads("edited-after.rs")
        .reads("written-in-the-shell.rs")
        .reads("not-edited-after-all.rs")
        .edits("edited-before.rs")
        .compacts()
        .edits("edited-after.rs")
        .runs("echo more >> written-in-the-shell.rs")
        .answered(
            "Edit",
            &json!({"file_path": "not-edited-after-all.rs"}),
            true,
            REFUSED,
        )
        .reads("same.rs")
        .reads("edited-before.rs")
        .reads("edited-after.rs")
        .reads("written-in-the-shell.rs")
        .reads("not-edited-after-all.rs")
        .reads("new.rs");
    let of_one = world.of_one(told);
    assert_eq!(reads(&of_one), (6, 2), "{of_one:#}");
    assert_eq!(
        files(&of_one),
        [("not-edited-after-all.rs", 1, 1), ("same.rs", 1, 1)]
    );
}

#[test]
fn a_command_that_shows_and_changes_a_file_does_so_in_the_order_it_names() {
    for (command, expected) in [
        ("cat a.rs && echo more >> a.rs", (1, 0)),
        (r#"echo "$(tail -n +2 a.rs)" > a.rs"#, (1, 0)),
        ("cat a.rs $(touch a.rs)", (1, 1)),
        ("cat a.rs; sed -i s/x/y/ a.rs", (1, 0)),
        ("cat a.rs | sed s/x/y/ | tee a.rs", (1, 0)),
        ("cd src && cat ../a.rs && rm ../a.rs", (1, 0)),
        ("cat a.rs; sed -i s/x/y/ a.rs; cat a.rs", (1, 1)),
        ("sed -i s/x/y/ a.rs && cat a.rs", (1, 1)),
        ("echo more >> a.rs; cat a.rs", (1, 1)),
        ("cat a.rs > b.rs", (1, 1)),
        (
            "cd \"$(git rev-parse --show-toplevel)\" && cat a.rs",
            (1, 1),
        ),
        ("make gate; cat a.rs; echo more >> a.rs", (1, 0)),
        ("cat a.rs; echo more >> a.rs; make gate", (1, 0)),
    ] {
        let told = Told::new().runs(command).compacts().reads("a.rs");
        let of_one = World::new().of_one(told);
        assert_eq!(reads(&of_one), expected, "{command}: {of_one:#}");
    }
    let told = Told::new()
        .reads("a.rs")
        .compacts()
        .runs("cat a.rs; echo more >> a.rs; cat a.rs");
    let of_one = World::new().of_one(told);
    assert_eq!(reads(&of_one), (1, 1), "{of_one:#}");
}

#[test]
fn the_tokens_before_are_shown_when_only_those_after_are_unknown() {
    let world = World::new();
    let told = Told::new().compacted_with_only_the_tokens_before(9000);
    let of_one = world.of_one(told);
    assert_eq!(of_one["compactions"][0]["tokens_before"], 9000);
    assert_eq!(of_one["compactions"][0]["tokens_after"], Value::Null);
    let words = world.prints(&EVER);
    assert!(
        words.contains("Tokens before: 9,000, known for 1 of 1 compactions\nTokens after: unknown"),
        "{words}"
    );
    let row = |words: &str| {
        let row = words.lines().find(|line| line.starts_with("one "));
        let cells = row.unwrap().split_whitespace().map(str::to_owned);
        cells.collect::<Vec<String>>()
    };
    assert_eq!(row(&words)[2..4], ["9,000", "unknown"], "{words}");

    world.session("two", Told::new().compacted(2000, 200));
    let all = &world.shows()["all"];
    assert_eq!(
        (
            &all["tokens_before"],
            &all["tokens_after"],
            &all["compactions_of_unknown_size_before"],
            &all["compactions_of_unknown_size_after"],
        ),
        (&json!(11_000), &json!(200), &json!(0), &json!(1))
    );
    let words = world.prints(&EVER);
    assert!(
        words.contains("Tokens before: 11,000, known for 2 of 2 compactions")
            && words.contains("Tokens after: 200, known for 1 of 2 compactions")
            && words.contains("These two do not cover the same compactions"),
        "{words}"
    );
}

#[test]
fn a_file_read_twice_on_one_side_of_a_compaction_is_not_read_again() {
    let world = World::new();
    let told = Told::new()
        .reads("before.rs")
        .reads("before.rs")
        .compacts()
        .reads("after.rs")
        .reads("after.rs");
    let of_one = world.of_one(told);
    assert_eq!(reads(&of_one), (2, 0), "{of_one:#}");
}

#[test]
fn a_read_after_the_second_compaction_is_compared_with_everything_before_it() {
    let world = World::new();
    let told = Told::new()
        .reads("first.rs")
        .compacted(354_100, 100)
        .reads("between.rs")
        .compacted(2000, 200)
        .reads("first.rs")
        .reads("between.rs");
    let of_one = world.of_one(told);
    assert_eq!(reads(&of_one), (3, 2), "{of_one:#}");
    assert_eq!(files(&of_one), [("between.rs", 1, 1), ("first.rs", 1, 1)]);
    let all = &world.shows()["all"];
    assert_eq!(
        (
            &all["compactions"],
            &all["tokens_before"],
            &all["tokens_after"]
        ),
        (&json!(2), &json!(356_100), &json!(300))
    );
}

#[test]
fn what_a_subagent_read_is_not_the_sessions_own_and_what_it_wrote_is_new() {
    let world = World::new();
    let of_the_subagent = Told::new()
        .reads("only-the-subagent.rs")
        .later(4)
        .edits("changed-by-it.rs")
        .compacts()
        .reads("only-the-subagent.rs");
    world.subagent("one", of_the_subagent);
    let told = Told::new()
        .reads("changed-by-it.rs")
        .reads("same.rs")
        .compacts()
        .later(4)
        .reads("only-the-subagent.rs")
        .reads("changed-by-it.rs")
        .reads("same.rs");
    let of_one = world.of_one(told);
    assert_eq!(reads(&of_one), (3, 1), "{of_one:#}");
    assert_eq!(files(&of_one), [("same.rs", 1, 1)]);
    assert_eq!(of_one["compactions"].as_array().unwrap().len(), 1);
}

#[test]
fn a_session_without_a_compaction_counts_only_in_the_total() {
    let world = World::new();
    world.session("plain", Told::new().reads("same.rs").reads("same.rs"));
    let none = world.prints(&EVER);
    assert!(none.contains("1 session with an event"), "{none}");
    assert!(none.contains("none of them compacted"), "{none}");
    world.session("one", Told::new().reads("a.rs").compacts().reads("a.rs"));
    let shown = world.shows();
    assert_eq!(shown["sessions"].as_array().unwrap().len(), 1, "{shown:#}");
    assert_eq!(shown["sessions"][0]["session"], "one");
    let all = &shown["all"];
    assert_eq!(
        (&all["sessions"], &all["compacted"]),
        (&json!(2), &json!(1))
    );
    let words = world.prints(&EVER);
    assert!(!words.contains("plain"), "{words}");
    assert!(
        words.contains("2 sessions with an event") && words.contains("1 of them compacted, once"),
        "{words}"
    );
    let recent = world.prints(&["--since", "1h"]);
    assert!(recent.contains("looks further back"), "{recent}");
}

#[test]
fn a_command_that_shows_a_file_reads_it_once_and_a_search_does_not() {
    let world = World::new();
    let inside = world.root().join("src/a.rs");
    let told = Told::new()
        .reads(inside.to_str().unwrap())
        .runs("grep -n word src/searched.rs")
        .compacts()
        .runs("cd src && sed -n 1,5p a.rs; sed -n 9,12p ./a.rs; cat ../src/*.rs")
        .runs("cat src/searched.rs");
    let of_one = world.of_one(told);
    assert_eq!(reads(&of_one), (2, 1), "{of_one:#}");
    assert_eq!(files(&of_one), [("src/a.rs", 1, 1)]);
}

#[test]
fn files_are_ranked_by_sessions_and_those_outside_the_checkout_have_no_name() {
    let world = World::new();
    let secret = "/elsewhere/of-someone/notes.txt";
    let again = |files: &[&str]| {
        let before = files
            .iter()
            .fold(Told::new(), |told, file| told.reads(file));
        files
            .iter()
            .fold(before.compacts(), |told, file| told.reads(file))
    };
    world.session("one", again(&["common.rs", secret]).reads(secret));
    world.session("two", again(&["common.rs", "rare.rs"]));
    let shown = world.shows();
    assert_eq!(
        files(&shown["all"]),
        [
            ("common.rs", 2, 2),
            ("(outside the checkout)", 1, 2),
            ("rare.rs", 1, 1)
        ]
    );
    let words = world.prints(&EVER);
    assert!(!format!("{shown}{words}").contains("of-someone"), "{words}");
    let first = world.prints(&[&EVER[..], &["--limit", "1"]].concat());
    assert!(first.contains("and 2 more: --limit 3"), "{first}");
}

#[test]
fn a_check_run_again_counts_only_on_unchanged_files() {
    let passed = "the check gate passed.";
    let running = "the check gate is still running: job 7 has run for 9s";
    let asks =
        |told: Told, said: &str| told.answered(RUN_CHECK, &json!({"check": "gate"}), false, said);
    let again = |told: Told| told.runs("make gate");
    for (what, told, expected) in [
        (
            "the same command",
            again(Told::new().runs("make gate").compacts()),
            (1, 1),
        ),
        (
            "after an edit",
            again(Told::new().runs("make gate").compacts().edits("a.rs")),
            (1, 0),
        ),
        (
            "after a merge",
            again(
                Told::new()
                    .runs("make gate")
                    .compacts()
                    .runs("git merge main"),
            ),
            (1, 0),
        ),
        (
            "before a merge in the same command",
            again(Told::new().runs("make gate && git merge main").compacts()),
            (1, 0),
        ),
        (
            "after a merge in the same command",
            again(Told::new().runs("git merge main && make gate").compacts()),
            (1, 1),
        ),
        (
            "with its output kept in the checkout",
            again(
                Told::new()
                    .runs("make gate 2>&1 | tee gate-$(date).log")
                    .compacts(),
            ),
            (1, 1),
        ),
        (
            "before an edit in the same command",
            again(
                Told::new()
                    .runs("make gate > gate.log; touch a.rs")
                    .compacts(),
            ),
            (1, 0),
        ),
        (
            "after a file written elsewhere",
            again(
                Told::new()
                    .runs("make gate")
                    .compacts()
                    .edits("/elsewhere/note"),
            ),
            (1, 1),
        ),
        (
            "another folder",
            again(Told::new().runs("cd sub && make gate").compacts()),
            (1, 0),
        ),
        (
            "with the tool",
            asks(asks(Told::new(), passed).compacts(), passed),
            (1, 1),
        ),
        (
            "waited for across the compaction",
            asks(asks(Told::new(), running).compacts(), passed),
            (0, 0),
        ),
        (
            "not run as it had passed",
            asks(
                asks(Told::new(), passed).compacts(),
                "the check gate was not run: it already passed",
            ),
            (0, 0),
        ),
    ] {
        let of_one = World::new().of_one(told);
        assert_eq!(checks(&of_one), expected, "{what}: {of_one:#}");
    }
}

#[test]
fn what_filled_the_conversation_is_told_by_tool_in_bytes_largest_first() {
    let world = World::new();
    let says = |told: Told, tool: &str, bytes: usize| {
        told.answered(tool, &json!({}), false, &"é".repeat(bytes / 2))
    };
    let told = says(says(says(Told::new(), "Grep", 10), "Bash", 20), "Grep", 30).compacts();
    let told = says(told, "Bash", 30).compacts();
    let of_one = world.of_one(says(told, "Read", 900));
    assert_eq!(
        of_one["answers_before"],
        json!([
            {"tool": "Bash", "answers": 2, "bytes": 50},
            {"tool": "Grep", "answers": 2, "bytes": 40},
        ])
    );
    let words = world.prints(&EVER);
    assert!(!words.contains('é'), "{words}");
}

#[test]
fn a_compaction_copied_into_a_fork_counts_only_where_it_happened() {
    let world = World::new();
    world.session("one", Told::new().reads("a.rs").compacts());
    let mut fork = Told::new().reads("a.rs").compacts().copied();
    fork = fork.reads("a.rs");
    world.session("fork", fork);
    let shown = world.shows();
    assert_eq!(shown["sessions"].as_array().unwrap().len(), 1, "{shown:#}");
    assert_eq!(shown["sessions"][0]["session"], "one");
}

#[test]
fn a_codex_history_is_read_alike_and_its_tokens_are_unknown() {
    let world = World::new();
    let line = |second: usize, kind: &str, payload: Value| {
        let line = json!({"timestamp": at(second), "type": kind, "payload": payload});
        format!("{line}\n")
    };
    let item = |second: usize, item: Value| {
        let payload = json!({"type": "item_completed", "item": item});
        line(second, "event_msg", payload)
    };
    let shows = |second: usize, file: &str| {
        let command = ["bash", "-lc", &format!("cat {file}")];
        let ran = json!({
            "type": "CommandExecution", "id": format!("x{second}"), "command": command,
            "status": "completed", "exit_code": 0, "aggregated_output": "out"
        });
        item(second, ran)
    };
    let changed = world.root().join("changed.rs");
    let changes = json!({
        "type": "FileChange", "id": "f", "status": "completed",
        "changes": {changed.to_str().unwrap(): {"type": "update"}}
    });
    let history = [
        line(
            0,
            "session_meta",
            json!({"id": "codex-one", "cwd": world.root(), "source": "cli"}),
        ),
        shows(1, "same.rs"),
        shows(2, "changed.rs"),
        item(3, json!({"type": "ContextCompaction", "id": "c"})),
        item(4, changes),
        shows(5, "same.rs"),
        shows(6, "changed.rs"),
    ];
    let sessions = world.at("codex/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("rollout-one.jsonl"), history.concat()).unwrap();
    let shown = world.shows();
    assert_eq!(reads(&shown["sessions"][0]), (2, 1), "{shown:#}");
    assert_eq!(files(&shown["all"]), [("same.rs", 1, 1)]);
    let all = &shown["all"];
    assert_eq!(all["compactions_of_unknown_size_before"], 1);
    assert_eq!(all["compactions_of_unknown_size_after"], 1);
    let words = world.prints(&EVER);
    assert!(
        words.contains("The tokens of 1 of 1 compactions are unknown"),
        "{words}"
    );
}
