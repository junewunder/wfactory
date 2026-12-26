#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const WITH_INSTRUCTIONS: &str = "with-instructions";
const NEVER_PRINTED: &str = "marmalade";
const LAST_30_DAYS: [&str; 2] = ["--since", "30d"];

struct World {
    dir: tempfile::TempDir,
}

struct Did {
    tool: &'static str,
    input: Value,
    failed: Option<bool>,
}

enum Line {
    Typed(String),
    Did(Did),
}

fn guide(front: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\n{front}\n+++\n{body}\n")
}

fn edits(file: &str) -> Line {
    Line::Did(Did {
        tool: "Edit",
        input: json!({"file_path": file, "new_string": NEVER_PRINTED}),
        failed: Some(false),
    })
}

fn runs(command: &str) -> Line {
    Line::Did(Did {
        tool: "Bash",
        input: json!({"command": command, "description": NEVER_PRINTED}),
        failed: Some(false),
    })
}

fn types(text: &str) -> Line {
    Line::Typed(text.to_owned())
}

impl World {
    fn of(files: &[(&str, String)]) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.root()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        for (file, text) in files {
            world.put(file, text);
        }
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.root().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.root())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOOK_GUIDES", WITH_INSTRUCTIONS)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, _) in STEP {
            command.env_remove(name);
        }
        command
    }

    fn hook_gives(&self, session: &str, mut input: Value) -> String {
        input["session_id"] = json!(session);
        input["cwd"] = json!(self.root());
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return String::new();
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let told = &answer["hookSpecificOutput"]["additionalContext"];
        told.as_str().unwrap().to_owned()
    }

    fn hook_gives_for_an_edit(&self, session: &str, file: &str) -> String {
        let input = json!({
            "hook_event_name": "PostToolUse", "tool_name": "Edit",
            "tool_input": {"file_path": self.root().join(file)}, "tool_response": {},
        });
        self.hook_gives(session, input)
    }

    fn hook_gives_for_a_request(&self, session: &str, prompt: &str) -> String {
        let input = json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt});
        self.hook_gives(session, input)
    }

    fn hook_gives_for_a_command(&self, session: &str, command: &str) -> String {
        let of = |event: &str| {
            json!({
                "hook_event_name": event, "tool_name": "Bash", "tool_use_id": session,
                "tool_input": {"command": command}, "tool_response": {},
            })
        };
        assert_eq!(self.hook_gives(session, of("PreToolUse")), "");
        let ran = command_in_world("sh", self.dir.path())
            .args(["-c", command])
            .current_dir(self.root())
            .status();
        assert!(ran.unwrap().success());
        self.hook_gives(session, of("PostToolUse"))
    }

    fn tries(&self, args: &[&str]) -> Output {
        self.command(&["guides", "try"])
            .args(args)
            .output()
            .unwrap()
    }

    fn tried(&self, args: &[&str]) -> Value {
        let output = self.tries(&[args, &["--json"]].concat());
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let output = self.tries(args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn transcript(&self, session: &str) -> PathBuf {
        let folder = self
            .root()
            .to_string_lossy()
            .replace(|letter: char| !letter.is_ascii_alphanumeric(), "-");
        let projects = self.dir.path().join("config/projects");
        projects.join(folder).join(format!("{session}.jsonl"))
    }

    fn session(&self, name: &str, lines: &[Line]) {
        self.session_that_ended(name, Timestamps::Now, lines);
    }

    fn session_that_ended(&self, name: &str, when: Timestamps, lines: &[Line]) {
        let mut text = String::new();
        for (nth, line) in lines.iter().enumerate() {
            let id = format!("{name}-{nth}");
            let mut add = |mut line: Value| {
                line["uuid"] = json!(id);
                line["sessionId"] = json!(name);
                line["cwd"] = json!(self.root());
                line["timestamp"] = json!(when.text());
                text += &format!("{line}\n");
            };
            match line {
                Line::Typed(typed) => add(json!({
                    "type": "user", "origin": {"kind": "human"},
                    "message": {"role": "user", "content": typed},
                })),
                Line::Did(did) => {
                    let mut input = did.input.clone();
                    if let Some(file) = did.input["file_path"].as_str() {
                        input["file_path"] = json!(self.root().join(file));
                    }
                    add(json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "id": id, "name": did.tool, "input": input}
                    ]}}));
                    if let Some(failed) = did.failed {
                        add(json!({"type": "user", "message": {"content": [{
                            "type": "tool_result", "tool_use_id": id, "is_error": failed,
                            "content": NEVER_PRINTED,
                        }]}}));
                    }
                }
            }
        }
        let file = self.transcript(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn log(&self, events: impl FnOnce()) {
        let state = self.dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
            panic!("{error}")
        })
        .unwrap();
        test_log::captured_by(layer, events);
        drop(guard);
    }

    fn logged(&self, name: &str) -> usize {
        logdb::Reader::open(&self.dir.path().join("state/log.db"), None)
            .unwrap()
            .events(&logdb::Filter {
                name: Some(name.to_owned()),
                limit: 100,
                ..logdb::Filter::default()
            })
            .unwrap()
            .len()
    }
}

#[derive(Clone, Copy)]
enum Timestamps {
    Now,
    LongAgo,
}

impl Timestamps {
    #[expect(
        clippy::disallowed_methods,
        reason = "the command under test counts back from the machine's own clock"
    )]
    fn text(self) -> String {
        match self {
            Timestamps::Now => wf::Timestamp::now().to_string(),
            Timestamps::LongAgo => String::from("2020-01-01T00:00:00Z"),
        }
    }
}

fn row<'a>(tried: &'a Value, guide: &str) -> &'a Value {
    let rows = tried["guides"].as_array().unwrap();
    rows.iter()
        .find(|row| row["guide"] == guide)
        .unwrap_or_else(|| panic!("{guide}: {tried}"))
}

fn every_kind_of_guide() -> World {
    let long: String = (0..60)
        .map(|nth| format!("Line {nth} of it.\n\n"))
        .collect();
    World::of(&[
        (
            "guides/top.md",
            guide("paths = [\"shared/**\"]", "Share.\n\nTwice."),
        ),
        (
            "guides/all-rust.md",
            guide("paths = [\"**/*.rs\"]", "Mind \"Rust\" \u{e9}."),
        ),
        (
            "guides/releases.md",
            guide("words = [\"release\"]\npaths = [\"dist/**\"]", "Tag first."),
        ),
        ("guides/ships.md", guide("words = [\"ship it\"]", "Ship.")),
        (
            "guides/areas.md",
            guide(
                "[[areas]]\npaths = [\"shared/**\"]\nfrom = \"docs/a.md#one\"\n[[areas]]\npaths = [\"apps/**\"]\nfrom = \"docs/long.md\"",
                "",
            ),
        ),
        (
            "guides/counterpart.md",
            guide(
                "finished = { changed = [\"apps/a/**\"], untouched = [\"apps/b/**\"] }",
                "Both?",
            ),
        ),
        (
            "guides/tests.md",
            guide("failed = { check = \"tests\" }", "Look."),
        ),
        ("guides/broken.md", String::from("no front matter")),
        (
            "docs/a.md",
            String::from("# One\n\nFirst.\n\n# Two\n\nSecond.\n"),
        ),
        ("docs/long.md", format!("# Long\n\n{long}")),
        (
            "apps/a/guides/of-a.md",
            guide("paths = [\"src/**\"]", "Mind a."),
        ),
        (
            "apps/a/guides/top.md",
            guide("paths = [\"src/**\"]", "Another top."),
        ),
        ("apps/b/AGENTS.md", String::from("Mind the live service.\n")),
        ("CLAUDE.md", String::from("Top.")),
        (".gitignore", String::from("target/\n*.log\n!kept.log\n")),
        ("apps/a/src/x.rs", String::new()),
        ("apps/b/src/x.rs", String::new()),
        ("shared/x.rs", String::new()),
    ])
}

#[test]
fn what_it_prints_for_an_edit_is_what_the_hook_gives_a_new_session_in_every_fixture() {
    let world = every_kind_of_guide();
    let outside = world.dir.path().join("outside.rs");
    let mut given = 0;
    for (nth, file) in [
        "shared/x.rs",
        "shared/not-there-yet.txt",
        "apps/a/src/x.rs",
        "apps/a/src/deep/new.txt",
        "apps/b/src/x.rs",
        "apps/a/../b/src/x.rs",
        "dist/x",
        "README.md",
        "shared/target/x.rs",
        outside.to_str().unwrap(),
    ]
    .into_iter()
    .enumerate()
    {
        let from_the_hook = world.hook_gives_for_an_edit(&format!("s{nth}"), file);
        let tried = world.tried(&["--edit", file]);
        assert_eq!(tried["text"], from_the_hook, "{file}");
        if !from_the_hook.is_empty() {
            let shown = world.says(&["--edit", file]);
            assert!(shown.starts_with(&from_the_hook), "{file}: {shown}");
            given += 1;
        }
    }
    assert_eq!(given, 8);
}

#[test]
fn what_it_prints_for_a_request_or_a_command_is_what_the_hook_gives_too() {
    let world = every_kind_of_guide();
    for (nth, prompt) in [
        "Cut a release and ship it.",
        "Look into target/release",
        "Why?\n\n```\nship it\n```",
        "<task-notification>release</task-notification>",
    ]
    .into_iter()
    .enumerate()
    {
        let from_the_hook = world.hook_gives_for_a_request(&format!("p{nth}"), prompt);
        assert_eq!(world.tried(&["--request", prompt])["text"], from_the_hook);
        assert_eq!(from_the_hook.is_empty(), nth != 0, "{prompt}");
    }
    world.put("shared/tracked.log", "");
    world.put("shared/target/old.rs", "");
    world.git(&["add", "."]);
    world.git(&["add", "-f", "shared/tracked.log"]);
    world.git(&["commit", "-qm", "first"]);
    for (nth, command) in [
        "echo a > shared/x.rs",
        "touch apps/a/src/y.rs apps/b/src/y.rs",
        "rm apps/b/src/x.rs",
        "cat shared/x.rs",
        "echo a > shared/x.log",
        "mkdir -p target/shared && echo a > target/shared/x.rs",
        "rm -r shared/target",
        "echo a > shared/kept.log",
        "echo a > shared/tracked.log",
        "echo a > shared/y.log && echo a > apps/a/src/z.rs",
    ]
    .into_iter()
    .enumerate()
    {
        let tried = world.tried(&["--command", command]);
        let from_the_hook = world.hook_gives_for_a_command(&format!("c{nth}"), command);
        assert_eq!(tried["text"], from_the_hook, "{command}");
        assert_eq!(
            from_the_hook.is_empty(),
            (3..=6).contains(&nth),
            "{command}"
        );
    }
}

fn a_world_with_guides_on_a_command_and_a_read() -> World {
    World::of(&[
        (
            "guides/makes.md",
            guide("commands = [\"mkdir -p\"]", "Make."),
        ),
        (
            "guides/vendored.md",
            guide("reads = [\"vendor/**\"]", "Not ours."),
        ),
        ("vendor/x.c", String::from("int name;\n")),
    ])
}

#[test]
fn a_guide_on_a_command_or_a_read_is_tried_as_the_hook_gives_it() {
    let world = a_world_with_guides_on_a_command_and_a_read();
    world.git(&["add", "."]);
    world.git(&["commit", "-qm", "first"]);
    for (nth, (command, text)) in [
        ("mkdir -p out", "Make."),
        ("cat vendor/x.c", "Not ours."),
        ("cd vendor && ls", "Not ours."),
        ("echo mkdir -p vendor/x.c", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let tried = world.tried(&["--command", command]);
        assert_eq!(tried["text"], text, "{command}");
        let from_the_hook = world.hook_gives_for_a_command(&format!("s{nth}"), command);
        assert_eq!(from_the_hook, text, "{command}");
    }
    let tried = world.tried(&["--command", "ls"]);
    assert_eq!(tried["not_given"].as_array().unwrap().len(), 2, "{tried}");
}

#[test]
fn past_sessions_are_held_against_guides_on_a_command_or_a_read() {
    let world = a_world_with_guides_on_a_command_and_a_read();
    let reads = |failed: bool| {
        Line::Did(Did {
            tool: "Read",
            input: json!({"file_path": "vendor/x.c"}),
            failed: Some(failed),
        })
    };
    world.session("in-the-shell", &[runs("cat vendor/x.c")]);
    world.session("with-the-tool", &[reads(false)]);
    world.session("in-vain", &[reads(true)]);
    world.session("makes", &[runs("mkdir -p out")]);
    let work = world.root().join(".wf/work/unit-4-a1");
    world.log(|| {
        let input = format!("cd {} && cat vendor/x.c", work.display());
        tracing::debug!(
            name: "session.tool",
            unit = 4, attempt = 1, session = "lane", n = 0, tool = "Bash", input,
            "session.tool"
        );
    });
    let tried = world.tried(&LAST_30_DAYS);
    let counted = |guide: &str| {
        let row = row(&tried, guide);
        json!([
            row["came_to"],
            row["sessions"],
            row["examples"][0]["matched"]
        ])
    };
    assert_eq!(counted("vendored"), json!([3, 5, "vendor/x.c"]));
    assert_eq!(counted("makes"), json!([1, 5, "mkdir -p"]));
}

#[test]
fn past_sessions_are_held_against_a_guide_on_a_library_by_what_the_files_import_today() {
    let world = World::of(&[
        (
            "guides/streams.md",
            guide("uses = [\"streams@3\"]", "Close."),
        ),
        ("a.ts", String::from("import { x } from \"streams\";\n")),
        ("b.ts", String::from("y();\n")),
    ]);
    world.session("imports", &[edits("b.ts"), edits("a.ts")]);
    world.session("does-not", &[edits("b.ts")]);
    let tried = world.tried(&LAST_30_DAYS);
    let row = row(&tried, "streams");
    assert_eq!(row["came_to"], 1, "{row}");
    assert_eq!(row["sessions"], 2, "{row}");
    assert_eq!(row["examples"][0]["matched"], "streams@3", "{row}");
}

#[test]
fn a_guide_with_no_room_is_only_named_as_the_hook_names_it() {
    let body = ["word"; 180].join(" ");
    let world = World::of(&[
        ("guides/around.md", guide("paths = [\"**\"]", &body)),
        ("guides/exact.md", guide("paths = [\"src/x.rs\"]", &body)),
        ("guides/near.md", guide("paths = [\"src/**\"]", &body)),
    ]);
    let tried = world.tried(&["--edit", "src/x.rs"]);
    assert_eq!(tried["text"], world.hook_gives_for_an_edit("s", "src/x.rs"));
    let names = |list: &str| -> Vec<&str> {
        let rows = tried[list].as_array().unwrap().iter();
        rows.map(|row| row["guide"].as_str().unwrap()).collect()
    };
    assert_eq!(names("given"), ["exact", "near"]);
    assert_eq!(names("only_named"), ["around"]);
    assert_eq!(names("not_given"), [""; 0]);
}

#[test]
fn each_other_guide_with_such_a_cue_is_named_with_why_it_did_not_come() {
    let world = every_kind_of_guide();
    let why = |args: &[&str], guide: &str| -> Vec<String> {
        let tried = world.tried(args);
        let rows = tried["not_given"].as_array().unwrap().iter();
        rows.filter(|row| row["guide"] == guide)
            .map(|row| row["why"].as_str().unwrap().to_owned())
            .collect()
    };
    let edit = ["--edit", "apps/a/src/x.rs"];
    assert_eq!(
        why(&edit, "releases"),
        ["its paths are dist/**, which does not match apps/a/src/x.rs"]
    );
    for of_another_kind in ["ships", "counterpart", "tests", "of-a"] {
        assert_eq!(why(&edit, of_another_kind), [""; 0], "{of_another_kind}");
    }
    assert_eq!(why(&edit, "areas").len(), 1);
    assert_eq!(
        why(&["--request", "read target/release/x"], "releases"),
        [
            "the request has \"release\" only as part of a longer name, or in a code block, a quote or pasted text"
        ]
    );
    assert_eq!(
        why(&["--request", "hello"], "ships"),
        ["the request says none of its words: ship it"]
    );
    assert_eq!(
        why(&["--command", "python3 fix.py"], "releases"),
        [
            "the words of \"python3 fix.py\" name no file here that it changes, and what a script changes shows only once it ran"
        ]
    );
    let ignored = ["--command", "echo a > shared/x.log"];
    assert_eq!(
        why(&ignored, "top"),
        [
            "its paths are src/** in apps/a, which does not match shared/x.log",
            "git ignores shared/x.log, and a command that changes an ignored file brings nothing"
        ]
    );
    assert_eq!(
        why(&ignored, "releases"),
        ["its paths are dist/**, which does not match shared/x.log"]
    );
    let shown = world.says(&["--request", "hello"]);
    assert!(shown.starts_with("A new session would get nothing.\n\nNot given:\n  "));
    assert!(shown.contains("guides check says what"), "{shown}");
}

#[test]
fn a_try_in_a_lane_answers_for_a_new_session_and_nothing_is_recorded_as_given() {
    let world = every_kind_of_guide();
    let mut in_a_lane = world.command(&["guides", "try", "--request", "ship it", "--json"]);
    let output = in_a_lane.envs(STEP).output().unwrap();
    let tried: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(tried["text"], "Ship.");
    world.tried(&["--edit", "shared/x.rs"]);
    world.tried(&["--command", "touch shared/y.rs"]);
    world.session("one", &[edits("shared/x.rs"), types("ship it")]);
    world.tried(&LAST_30_DAYS);
    assert!(!world.root().join("shared/y.rs").exists());
    assert_eq!(world.logged("guide.delivered"), 0);
    assert_ne!(world.hook_gives_for_an_edit("new", "shared/x.rs"), "");
    assert_eq!(world.logged("guide.delivered"), 3);
}

fn ten_sessions() -> World {
    let world = World::of(&[
        ("guides/some.md", guide("paths = [\"some/**\"]", "Some.")),
        ("guides/wide.md", guide("paths = [\"**\"]", "Wide.")),
        ("guides/none.md", guide("paths = [\"gone/**\"]", "None.")),
        ("guides/said.md", guide("words = [\"ship it\"]", "Said.")),
        (
            "guides/tests.md",
            guide("failed = { check = \"tests\" }", "Look."),
        ),
        (
            "guides/counterpart.md",
            guide(
                "finished = { changed = [\"some/**\"], untouched = [\"other/**\"] }",
                "Both?",
            ),
        ),
    ]);
    let five_times: Vec<Line> = (0..5).map(|nth| edits(&format!("some/{nth}.rs"))).collect();
    world.session("five-times", &five_times);
    world.session(
        "by-a-command",
        &[
            types(&format!("Kindly ship it, {NEVER_PRINTED}.")),
            runs("ls some"),
            runs(&format!("echo {NEVER_PRINTED} > some/a.rs")),
            edits("other/a.rs"),
        ],
    );
    world.session(
        "late",
        &[
            edits("other/a.rs"),
            runs("ls"),
            runs("ls"),
            edits("some/z.rs"),
        ],
    );
    for nth in 0..5 {
        world.session(&format!("elsewhere-{nth}"), &[edits("other/a.rs")]);
    }
    world.session("only-read", &[runs("cat some/a.rs")]);
    world.session(
        "failed",
        &[Line::Did(Did {
            tool: "Edit",
            input: json!({"file_path": "some/a.rs"}),
            failed: Some(true),
        })],
    );
    world
}

#[test]
fn of_ten_past_sessions_it_counts_each_that_would_have_got_a_guide_once() {
    let world = ten_sessions();
    let tried = world.tried(&LAST_30_DAYS);
    assert_eq!(tried["sessions_opened"], 10);
    let counted = |guide: &str| {
        let row = row(&tried, guide);
        json!([row["came_to"], row["sessions"], row["mark"]])
    };
    assert_eq!(counted("some"), json!([3, 10, null]));
    assert_eq!(counted("wide"), json!([8, 10, "to_more_than_half"]));
    assert_eq!(counted("none"), json!([0, 10, "to_none"]));
    assert_eq!(counted("said"), json!([1, 10, null]));
    assert_eq!(counted("counterpart"), json!([1, 10, null]));
    let some = row(&tried, "some");
    assert_eq!(
        some["at_call"],
        json!({"earliest": 1, "median": 2, "latest": 4})
    );
    let mut examples: Vec<(&str, u64, &str)> = some["examples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|came| {
            (
                came["session"].as_str().unwrap(),
                came["call"].as_u64().unwrap(),
                came["matched"].as_str().unwrap(),
            )
        })
        .collect();
    examples.sort_unstable();
    assert_eq!(
        examples,
        [
            ("by-a-command", 2, "some/a.rs"),
            ("five-times", 1, "some/0.rs"),
            ("late", 4, "some/z.rs"),
        ]
    );
    assert_eq!(row(&tried, "wide")["examples"].as_array().unwrap().len(), 3);
    assert_eq!(row(&tried, "said")["examples"][0]["matched"], "ship it");
    assert_eq!(row(&tried, "counterpart")["examples"][0]["call"], 5);
    assert!(row(&tried, "tests")["not_tried"].is_string());
    assert_eq!(counted("tests"), json!([0, 0, null]));
}

#[test]
fn it_says_so_in_words_and_prints_nothing_else_of_a_transcript() {
    let world = ten_sessions();
    let every = world.says(&LAST_30_DAYS);
    for says in [
        "would have come to 3 of 10 sessions, half of them by call 2 (earliest 1, latest 4)",
        "more than half of the sessions",
        "to no session",
        "session by-a-command, with the request before call 1: ship it",
        "session late, at call 4: some/z.rs",
    ] {
        assert!(every.contains(says), "{says}: {every}");
    }
    let json = world.tried(&LAST_30_DAYS).to_string();
    for hidden in [NEVER_PRINTED, "Kindly", "echo"] {
        assert!(
            !every.contains(hidden) && !json.contains(hidden),
            "{hidden}"
        );
    }
    let one = world.tried(&["some", "--since", "30d"]);
    assert_eq!(one["guides"].as_array().unwrap().len(), 1);
    let refused = world.tries(&["sum", "--since", "30d"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("counterpart, none, said, some"),
        "{refused:?}"
    );
    for wrong in [&["some"][..], &[], &["--edit", "a", "--request", "b"]] {
        assert_eq!(world.tries(wrong).status.code(), Some(2), "{wrong:?}");
    }
}

#[test]
fn a_session_that_cannot_be_read_whole_is_counted_apart_unless_it_matched() {
    let world = ten_sessions();
    let broken = |name: &str, lines: &[Line]| {
        world.session(name, lines);
        let file = world.transcript(name);
        let mut text = std::fs::read_to_string(&file).unwrap();
        text += "{\"type\": \"assistant\", \"mess\n";
        std::fs::write(file, text).unwrap();
    };
    broken("broken", &[edits("other/a.rs")]);
    broken("broken-and-matched", &[edits("some/a.rs")]);
    let subagents = world.transcript("elsewhere-0").with_extension("");
    std::fs::create_dir_all(subagents.join("subagents")).unwrap();
    world.session("elsewhere-0", &[edits("other/a.rs")]);
    std::fs::write(subagents.join("subagents/agent-a.jsonl"), [0xff, b'\n']).unwrap();
    let tried = world.tried(&["some", "--since", "30d"]);
    let some = row(&tried, "some");
    assert_eq!(
        json!([
            some["came_to"],
            some["sessions"],
            some["sessions_not_read_whole"]
        ]),
        json!([4, 10, 2])
    );
    let shown = world.says(&["some", "--since", "30d"]);
    assert!(shown.contains("2 more could not be read whole"), "{shown}");
}

#[test]
fn a_session_from_before_the_time_asked_for_is_not_counted() {
    let world = ten_sessions();
    world.session_that_ended("old", Timestamps::LongAgo, &[edits("some/a.rs")]);
    let counted = |since: &str| {
        let tried = world.tried(&["some", "--since", since]);
        row(&tried, "some")["sessions"].clone()
    };
    assert_eq!(counted("30d"), 10);
    assert_eq!(counted("36500d"), 11);
}

#[test]
fn a_lanes_session_counts_for_what_can_reach_a_lane_and_a_reviewer_for_nothing() {
    let world = ten_sessions();
    world.log(|| {
        let work = |unit: i64| world.root().join(format!(".wf/work/unit-{unit}-a1"));
        let input = json!({"file_path": work(3).join("some/a.rs")}).to_string();
        tracing::debug!(
            name: "session.tool",
            unit = 3, attempt = 1, session = "edited", n = 0, tool = "Edit", input,
            "session.tool"
        );
        let input = format!("cd {} && touch some/b.rs", work(4).display());
        tracing::debug!(
            name: "session.tool",
            unit = 4, attempt = 1, session = "ran", n = 0, tool = "Bash", input,
            "session.tool"
        );
        tracing::debug!(
            name: "review.tool",
            unit = 3, attempt = 1, session = "reviewed", n = 0, tool = "Bash", input = "ls",
            "review.tool"
        );
    });
    let tried = world.tried(&LAST_30_DAYS);
    assert_eq!(tried["sessions_of_lanes"], 2);
    let counted = |guide: &str| {
        let row = row(&tried, guide);
        json!([row["came_to"], row["sessions"]])
    };
    assert_eq!(counted("some"), json!([4, 12]));
    assert_eq!(counted("said"), json!([1, 10]));
}

#[test]
fn a_lanes_session_whose_log_cut_a_call_short_is_counted_apart_where_that_call_could_matter() {
    let world = ten_sessions();
    let changes: Vec<Value> = (0..9)
        .map(|nth| json!({"path": world.root().join(format!("some/{nth}.rs")), "kind": "update"}))
        .collect();
    let cut = |whole: String, chars: usize| -> String {
        assert!(whole.chars().count() > chars);
        whole.chars().take(chars).collect()
    };
    let edits = cut(json!(changes).to_string(), lane::TOOL_INPUT_CHARS);
    let command = cut(
        format!("echo {} > some/a.rs", "x".repeat(lane::BASH_COMMAND_CHARS)),
        lane::BASH_COMMAND_CHARS,
    );
    let whole = json!({"file_path": world.root().join("some/a.rs")}).to_string();
    let refused = Some("no-edits");
    world.log(|| {
        for (unit, tool, input, refused) in [
            (3, "Edit", &edits, None),
            (4, "Bash", &command, None),
            (5, "Edit", &edits, None),
            (5, "Edit", &whole, None),
            (6, "Edit", &edits, refused),
        ] {
            let session = format!("lane-{unit}");
            tracing::debug!(
                name: "session.tool",
                unit, attempt = 1, session, n = 0, tool, input, refused,
                "session.tool"
            );
        }
    });
    let tried = world.tried(&LAST_30_DAYS);
    assert_eq!(tried["sessions_of_lanes"], 4);
    assert_eq!(tried["calls_cut_short"], 4);
    let counted = |guide: &str| {
        let row = row(&tried, guide);
        json!([
            row["came_to"],
            row["sessions"],
            row["sessions_not_read_whole"]
        ])
    };
    assert_eq!(counted("some"), json!([4, 13, 1]));
    assert_eq!(counted("counterpart"), json!([2, 12, 2]));
    assert_eq!(counted("said"), json!([1, 10, 0]));
}

#[test]
fn a_guide_that_only_a_cut_edit_could_have_brought_is_not_marked_as_coming_to_none() {
    let world = World::of(&[("guides/some.md", guide("paths = [\"some/**\"]", "Some."))]);
    let path = world.root().join("some").join("x".repeat(300));
    let input: String = json!([{"path": path, "kind": "add"}])
        .to_string()
        .chars()
        .take(lane::TOOL_INPUT_CHARS)
        .collect();
    world.log(|| {
        tracing::debug!(
            name: "session.tool",
            unit = 3, attempt = 1, session = "cut", n = 0, tool = "Edit", input,
            "session.tool"
        );
    });
    let tried = world.tried(&LAST_30_DAYS);
    let some = row(&tried, "some");
    assert_eq!(
        json!([
            some["came_to"],
            some["sessions"],
            some["sessions_not_read_whole"],
            some["mark"]
        ]),
        json!([0, 0, 1, null])
    );
}

#[test]
fn a_past_command_that_changed_only_ignored_files_calls_for_nothing_and_an_edit_of_one_does() {
    let world = World::of(&[
        ("guides/some.md", guide("paths = [\"some/**\"]", "Some.")),
        (
            "guides/counterpart.md",
            guide(
                "finished = { changed = [\"some/**\"], untouched = [\"other/**\"] }",
                "Both?",
            ),
        ),
        (".gitignore", String::from("out/\n*.log\n")),
    ]);
    std::os::unix::fs::symlink("other", world.root().join("linked")).unwrap();
    world.session("redirected", &[runs("echo a > some/x.log")]);
    world.session(
        "removed",
        &[runs("rm -rf some/out"), runs("rm -f some/out/x")],
    );
    world.session(
        "after-one-git-refuses",
        &[runs("touch linked/x some/a.log some/b.log")],
    );
    let tried = world.tried(&LAST_30_DAYS);
    for guide in ["some", "counterpart"] {
        let row = row(&tried, guide);
        assert_eq!(
            json!([row["came_to"], row["sessions"]]),
            json!([0, 3]),
            "{row}"
        );
    }
    world.session("edited", &[edits("some/x.log")]);
    world.session("named-both", &[runs("touch some/x.log some/x.rs")]);
    let tried = world.tried(&LAST_30_DAYS);
    let some = row(&tried, "some");
    assert_eq!(json!([some["came_to"], some["sessions"]]), json!([2, 5]));
    let mut matched: Vec<&str> = some["examples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|came| came["matched"].as_str().unwrap())
        .collect();
    matched.sort_unstable();
    assert_eq!(matched, ["some/x.log", "some/x.rs"]);
}
