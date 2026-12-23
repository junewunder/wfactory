#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;

use mining::{FrictionName, MAX_SAMPLED_SESSIONS, StateLog, friction};
use regex::Regex;
use serde_json::{Value, json};
use tracing_subscriber::layer::SubscriberExt;

type ToolCall = (&'static str, Value);

const WORK_TREE: &str = "/w/t1";
const TOKEN: &str = "zq81-token-of-nobody";
const PROMPT: &str = "Ask Quillon about the Vexley merger";

fn bash(command: &str) -> ToolCall {
    ("Bash", json!({"command": command}))
}

fn read(path: &str) -> ToolCall {
    ("Read", json!({"file_path": path}))
}

fn logged(sessions: &[Vec<ToolCall>]) -> (tempfile::TempDir, StateLog) {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "Rename Vexley", "", "fix").unwrap();
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for (job, calls) in (10..).zip(sessions) {
            let transcript: Vec<String> = calls
                .iter()
                .map(|(tool, input)| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": tool, "input": input}
                    ]}})
                    .to_string()
                })
                .collect();
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new(WORK_TREE),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.join("\n")),
            });
        }
    });
    drop(guard);
    let log = StateLog::open(state.path()).unwrap();
    (state, log)
}

fn name_of(log: &StateLog, title: &str) -> FrictionName {
    let listed = friction(&log.calls(None, &[]).unwrap());
    let found = listed.friction.iter().find(|found| found.title == title);
    let found = found.unwrap_or_else(|| panic!("no friction titled {title} in {listed:#?}"));
    found.name.parse().unwrap()
}

fn sampled(sessions: &[Vec<ToolCall>], title: &str, around: usize) -> String {
    let (_state, log) = logged(sessions);
    let name = name_of(&log, title);
    log.sample(&name, around).unwrap().unwrap().text()
}

fn below_the_heading(text: &str) -> Vec<&str> {
    text.lines().skip(2).collect()
}

fn private_calls() -> Vec<ToolCall> {
    vec![
        read("/home/quillon/ledger/notes.md"),
        bash(&format!(
            "curl -s -H \"Authorization: Bearer {TOKEN}\" https://vexley.test/api"
        )),
        bash("cat /w/t1/src/lib.rs"),
        (
            "Agent",
            json!({"prompt": PROMPT, "description": "Look into Vexley"}),
        ),
        bash("cat ~/ledger/plan.md > /home/quillon/copy.md && git commit -m 'Tell Quillon'"),
        bash("python3 -c 'print(open(\"/home/quillon/ledger/sums.csv\"))'"),
        (
            "Edit",
            json!({"file_path": "/w/t1/src/main.rs", "old_string": PROMPT, "new_string": TOKEN}),
        ),
        (
            "Grep",
            json!({"pattern": "Quillon", "path": "/home/quillon/ledger"}),
        ),
        ("WebSearch", json!({"query": PROMPT})),
        bash("cat src/lib.rs"),
    ]
}

#[test]
fn private_calls_are_sampled_as_their_shape_tool_and_paths_in_the_work_tree() {
    let sample = sampled(&[private_calls()], "cat <path>", 9);
    assert_eq!(
        below_the_heading(&sample),
        [
            "session A",
            "  0 Read <outside>",
            "  1 Bash curl -s -H <str> <path>",
            "* 2 Bash cat src/lib.rs",
            "  3 Agent",
            "  4 Bash cat <outside> ><outside>; git commit -m <str>",
            "  5 Bash python",
            "  6 Edit src/main.rs",
            "  7 Grep <outside>",
            "  8 WebSearch",
            "* 9 Bash cat src/lib.rs",
        ]
    );
}

#[test]
fn no_quoted_word_outside_path_or_prompt_of_the_inputs_is_anywhere_in_the_sample() {
    let quoted = Regex::new(r#"'([^']*)'|"([^"]*)""#).unwrap();
    let outside = Regex::new(r"(?:~|/home)/[\w./-]+|https?://\S+").unwrap();
    let word = Regex::new(r"[\w-]{4,}").unwrap();
    let mut private: BTreeSet<String> = BTreeSet::new();
    for (tool, input) in private_calls() {
        let strings = input.as_object().unwrap().values();
        for text in strings.map(|value| value.as_str().unwrap()) {
            let mut hidden: Vec<&str> = outside.find_iter(text).map(|at| at.as_str()).collect();
            private.extend(hidden.iter().map(|path| String::from(*path)));
            if tool == "Bash" {
                hidden.extend(quoted.captures_iter(text).flat_map(|found| {
                    let inside = [found.get(1), found.get(2)];
                    inside.into_iter().flatten().map(|at| at.as_str())
                }));
            } else if !text.starts_with('/') {
                hidden.push(text);
            }
            let words = hidden.iter().flat_map(|text| word.find_iter(text));
            private.extend(words.map(|at| at.as_str().to_owned()));
        }
    }
    for expected in [
        TOKEN,
        "quillon",
        "Quillon",
        "Bearer",
        "~/ledger/plan.md",
        "/home/quillon/ledger/notes.md",
    ] {
        assert!(private.contains(expected), "{expected} is not looked for");
    }
    let sample = sampled(&[private_calls()], "cat <path>", 9);
    for hidden in &private {
        assert!(!sample.contains(hidden.as_str()), "{hidden} is in {sample}");
    }
}

#[test]
fn only_the_first_three_sessions_and_the_calls_near_the_friction_are_sampled() {
    let session = |file: &str| {
        let mut calls = vec![bash("git status"); 9];
        calls[1] = bash(&format!("cat src/{file}.rs"));
        calls[7] = bash(&format!("cat src/{file}.rs"));
        calls
    };
    let sessions = ["one", "two", "three", "four"].map(session);
    let sample = sampled(&sessions, "cat <path>", 1);
    let labels: Vec<&str> = sample
        .lines()
        .filter(|line| line.starts_with("session"))
        .collect();
    assert_eq!(labels, ["session A", "session B", "session C"]);
    assert_eq!(labels.len(), MAX_SAMPLED_SESSIONS);
    assert_eq!(
        below_the_heading(&sample)[..8],
        [
            "session A",
            "  0 Bash git status",
            "* 1 Bash cat src/one.rs",
            "  2 Bash git status",
            "  ...",
            "  6 Bash git status",
            "* 7 Bash cat src/one.rs",
            "  8 Bash git status",
        ]
    );
    let alone = sampled(&sessions, "cat <path>", 0);
    assert_eq!(
        below_the_heading(&alone)[..4],
        [
            "session A",
            "* 1 Bash cat src/one.rs",
            "  ...",
            "* 7 Bash cat src/one.rs"
        ]
    );
}

#[test]
fn the_heading_leaves_out_a_title_that_names_a_file_outside_the_work_tree() {
    let path = "/home/quillon/ledger/notes.md";
    let sample = sampled(&[vec![read(path), read(path)]], path, 5);
    assert!(sample.starts_with("read:"), "{sample}");
    assert!(!sample.contains("quillon"), "{sample}");
}

#[test]
fn an_input_too_long_to_log_whole_shows_its_path_when_that_was_kept() {
    let long = "Vexley ".repeat(lane::TOOL_INPUT_CHARS);
    let sample = sampled(
        &[vec![
            bash("git status"),
            (
                "Write",
                json!({"content": long, "file_path": "/w/t1/src/a.rs"}),
            ),
            (
                "Edit",
                json!({"file_path": "/w/t1/src/a.rs", "new_string": long}),
            ),
            (
                "NotebookEdit",
                json!({"notebook_path": "/w/t1/a.ipynb", "new_source": "x"}),
            ),
            (
                "Edit",
                json!([{"kind": "update", "path": "/w/t1/src/b.rs"}, {"kind": "add", "path": "/home/quillon/c"}]),
            ),
            ("Glob", json!({"pattern": "/home/quillon/*"})),
            ("odd tool\nname", json!({})),
            bash("git status"),
        ]],
        "git status",
        9,
    );
    assert_eq!(
        below_the_heading(&sample)[2..8],
        [
            "  1 Write <path>",
            "  2 Edit src/a.rs",
            "  3 NotebookEdit a.ipynb",
            "  4 Edit src/b.rs <outside>",
            "  5 Glob",
            "  6 <tool>",
        ]
    );
}
