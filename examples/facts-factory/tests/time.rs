#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const HOUR: i64 = 3600;
const NIGHT: i64 = 9 * HOUR;
const START: &str = "2026-01-01T09:00:00Z";
const REFUSED: &str = "The user doesn't want to proceed with this tool use.";
const EVER: [&str; 2] = ["--since", "36500d"];

struct World {
    dir: tempfile::TempDir,
}

fn at(second: i64) -> String {
    let start: wf::Timestamp = START.parse().unwrap();
    (start + wf::SignedDuration::from_secs(second)).to_string()
}

fn timed(second: i64, mut line: Value) -> Value {
    line["timestamp"] = json!(at(second));
    line
}

fn typed(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

fn says(text: &str) -> Value {
    json!({"type": "assistant", "message": {
        "id": "r", "model": "a-model", "stop_reason": "end_turn",
        "content": [{"type": "text", "text": text}]
    }})
}

fn calls(id: &str, tool: &str, input: &Value) -> Value {
    json!({"type": "assistant", "message": {
        "id": "r", "model": "a-model", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
    }})
}

fn runs(id: &str, command: &str) -> Value {
    calls(id, "Bash", &json!({"command": command}))
}

fn answered(id: &str) -> Value {
    json!({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": "out"}]},
        "toolUseResult": {"stdout": "out", "interrupted": false}
    })
}

fn refused(id: &str, said: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": said}
    ]}})
}

fn left_running(id: &str, task: &str) -> Value {
    let mut line = answered(id);
    line["toolUseResult"]["backgroundTaskId"] = json!(task);
    line
}

fn told_that_ended(task: &str) -> Value {
    typed(&format!(
        "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>ended</summary>\n</task-notification>"
    ))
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

    fn write(&self, file: &Path, session: &str, subagent: Option<&str>, lines: &[Value]) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lines: Vec<String> = lines
            .iter()
            .enumerate()
            .map(|(n, line)| {
                let mut line = line.clone();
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

    fn session(&self, session: &str, lines: &[Value]) {
        let file = self.projects().join(format!("{session}.jsonl"));
        self.write(&file, session, None, lines);
    }

    fn subagent(&self, session: &str, subagent: &str, lines: &[Value]) {
        let folder = self.projects().join(session).join("subagents");
        let file = folder.join(format!("agent-{subagent}.jsonl"));
        self.write(&file, session, Some(subagent), lines);
    }

    fn ran(&self, asked: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(["facts", "time"])
            .args(asked)
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.at("state"))
            .env(lane::CONFIG_DIR_VAR, self.at("claude"))
            .env("CODEX_HOME", self.at("codex"))
            .output()
            .unwrap()
    }

    fn prints(&self, asked: &[&str]) -> String {
        let output = self.ran(asked);
        assert!(output.status.success(), "{asked:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn shows(&self, asked: &[&str]) -> Value {
        serde_json::from_str(&self.prints(&[asked, &["--json"]].concat())).unwrap()
    }

    fn time_of(&self, session: &str) -> Value {
        self.shows(&[session])["sessions"][0].clone()
    }

    fn divides(&self, lines: &[Value], expected: &[(&str, i64)]) -> Value {
        self.session("one", lines);
        let time = self.time_of("one");
        assert_eq!(parts(&time), expected, "{time:#}");
        time
    }
}

fn parts(time: &Value) -> Vec<(&str, i64)> {
    let mut parts: Vec<(&str, i64)> = time["parts"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(part, spent)| (part.as_str(), spent["seconds"].as_i64().unwrap()))
        .filter(|(_, seconds)| *seconds > 0)
        .collect();
    parts.sort_unstable();
    let sum: i64 = parts.iter().map(|(_, seconds)| seconds).sum();
    assert_eq!(time["seconds"], sum, "{time:#}");
    parts
}

fn unsure(time: &Value) -> Vec<&str> {
    let parts = time["parts"].as_object().unwrap().iter();
    let unsure = parts.filter(|(_, spent)| spent["unsure"] == true);
    let mut unsure: Vec<&str> = unsure.map(|(part, _)| part.as_str()).collect();
    unsure.sort_unstable();
    unsure
}

fn shapes(time: &Value) -> Vec<(&str, i64)> {
    let shapes = time["commands"].as_array().unwrap().iter();
    let named = shapes.map(|shape| (shape["shape"].as_str(), shape["seconds"].as_i64()));
    named
        .map(|(shape, seconds)| (shape.unwrap(), seconds.unwrap()))
        .collect()
}

#[test]
fn an_hour_in_the_background_while_the_model_worked_is_the_models_and_is_listed_with_its_length() {
    let world = World::new();
    let mut lines = vec![
        timed(0, typed("go on")),
        timed(10, runs("c0", "cargo build --release")),
        timed(11, left_running("c0", "b1")),
    ];
    for turn in 0..6 {
        let id = format!("read-{turn}");
        let began = 11 + turn * 600;
        lines.push(timed(
            began + 598,
            calls(&id, "Read", &json!({"file_path": "a"})),
        ));
        lines.push(timed(began + 600, answered(&id)));
    }
    lines.push(timed(3612, told_that_ended("b1")));
    lines.push(timed(3620, says("Built.")));
    let time = world.divides(
        &lines,
        &[("commands", 1), ("model", 3607), ("other_tools", 12)],
    );
    assert_eq!(time["seconds"], 3620);
    assert_eq!(shapes(&time), [("cargo build --release", 3602)]);
}

#[test]
fn a_night_left_open_waits_for_a_person_and_the_total_is_given_with_and_without_it() {
    let world = World::new();
    let time = world.divides(
        &[
            timed(0, typed("go on")),
            timed(30, says("Done.")),
            timed(30 + NIGHT, typed("and more")),
            timed(50 + NIGHT, says("Done.")),
        ],
        &[("model", 50), ("person", NIGHT)],
    );
    assert_eq!(time["seconds"], 50 + NIGHT);
    assert_eq!(time["seconds_without_long_gaps"], 50);
    assert_eq!(time["parts"]["person"]["seconds_without_long_gaps"], 0);
    let words = world.prints(&["one"]);
    let total = words
        .lines()
        .find(|line| line.starts_with("total"))
        .unwrap();
    assert!(
        total.contains("9h 50s") && total.contains(" 50s "),
        "{words}"
    );
}

#[test]
fn only_a_gap_of_more_than_an_hour_is_left_out() {
    let world = World::new();
    for (gap, without) in [(HOUR, HOUR + 10), (HOUR + 1, 10)] {
        world.session(
            "one",
            &[
                timed(0, typed("go on")),
                timed(10, says("Done.")),
                timed(10 + gap, typed("thanks")),
            ],
        );
        let time = world.time_of("one");
        assert_eq!(time["seconds_without_long_gaps"], without, "{gap}");
    }
}

#[test]
fn two_subagents_at_work_at_once_count_their_time_once() {
    let world = World::new();
    let task = |id: &str| calls(id, "Agent", &json!({"prompt": "look"}));
    for (subagent, end) in [("a1", 100), ("a2", 160)] {
        world.subagent(
            "one",
            subagent,
            &[
                timed(10, typed("look")),
                timed(60, runs(subagent, "ls /tmp")),
                timed(70, answered(subagent)),
                timed(end, says("Looked.")),
            ],
        );
    }
    let time = world.divides(
        &[
            timed(0, typed("go on")),
            timed(10, task("t1")),
            timed(10, task("t2")),
            timed(101, answered("t1")),
            timed(165, answered("t2")),
            timed(170, says("Done.")),
        ],
        &[("commands", 10), ("model", 155), ("other_tools", 5)],
    );
    assert_eq!(time["seconds"], 170);
    assert_eq!(shapes(&time), [("ls <path>", 20)]);
    assert_eq!(time["commands"][0]["calls"], 2);
}

#[test]
fn a_subagent_that_goes_on_after_its_sessions_turn_is_the_model_and_then_the_session_is_woken() {
    let world = World::new();
    world.subagent(
        "one",
        "a1",
        &[timed(5, typed("look")), timed(100, says("Looked."))],
    );
    world.divides(
        &[
            timed(0, typed("go on")),
            timed(20, says("It looks.")),
            timed(110, told_that_ended("a1")),
            timed(115, says("Done.")),
        ],
        &[("model", 105), ("to_be_woken", 10)],
    );
}

#[test]
fn what_a_subagent_waits_for_between_its_turns_says_nothing_about_whom_the_session_waits_for() {
    let world = World::new();
    world.subagent(
        "one",
        "a1",
        &[
            timed(5, typed("look")),
            timed(15, says("Looked.")),
            timed(2010, typed("look again")),
            timed(2030, says("Looked again.")),
        ],
    );
    world.divides(
        &[
            timed(0, typed("go on")),
            timed(20, says("The build runs.")),
            timed(2000, told_that_ended("b1")),
            timed(2010, calls("m1", "SendMessage", &json!({"to": "a1"}))),
            timed(2011, answered("m1")),
            timed(2015, says("Asked again.")),
            timed(2040, told_that_ended("a1")),
            timed(2045, says("Done.")),
        ],
        &[("model", 55), ("to_be_woken", 1990)],
    );
}

#[test]
fn before_anything_was_asked_the_session_waits_for_a_person_and_a_subagent_for_nobody() {
    let world = World::new();
    for gap in [1200, NIGHT] {
        world.divides(
            &[
                timed(0, typed("<command-name>/clear</command-name>")),
                timed(1, typed("<local-command-stdout></local-command-stdout>")),
                timed(gap, typed("go on")),
                timed(gap + 10, says("Done.")),
            ],
            &[("model", 10), ("person", gap)],
        );
    }

    let world = World::new();
    let mut told_by_the_app = typed("Look.");
    told_by_the_app["isMeta"] = json!(true);
    world.subagent(
        "one",
        "a1",
        &[
            timed(20, told_by_the_app.clone()),
            timed(30, told_by_the_app),
            timed(50, says("Looked.")),
        ],
    );
    world.divides(
        &[
            timed(0, typed("go on")),
            timed(10, says("It looks.")),
            timed(60, told_that_ended("a1")),
            timed(65, says("Done.")),
        ],
        &[("model", 45), ("to_be_woken", 20)],
    );
}

#[test]
fn a_command_stopped_while_it_ran_keeps_its_length_and_one_refused_before_is_not_listed() {
    let world = World::new();
    let stopped = "Correction to the text above: this call was stopped while running, not refused before it ran.";
    let reason = "To tell you how to proceed, the user said:\nToo slow.";
    let ran = (
        vec![("commands", 2400), ("model", 15)],
        vec![("cargo test", 2400)],
    );
    let never_ran = (vec![("model", 15), ("person", 2400)], vec![]);
    for (said, (divided, listed)) in [
        (
            format!("{REFUSED} STOP what you are doing. {stopped}"),
            &ran,
        ),
        (format!("{REFUSED} {reason}\n\n{stopped}"), &ran),
        (format!("{REFUSED} STOP what you are doing."), &never_ran),
        (format!("{REFUSED} {reason}"), &never_ran),
    ] {
        let time = world.divides(
            &[
                timed(0, typed("go on")),
                timed(5, runs("c0", "cargo test")),
                timed(2405, refused("c0", &said)),
                timed(2415, says("Stopped.")),
            ],
            divided,
        );
        assert_eq!(shapes(&time), *listed, "{said}");
    }
}

#[test]
fn an_event_without_a_time_is_counted_and_only_the_parts_beside_it_are_unsure() {
    let world = World::new();
    let time = world.divides(
        &[
            timed(0, typed("go on")),
            timed(10, runs("c0", "make all")),
            answered("c0"),
            timed(40, says("Done.")),
            timed(100, typed("thanks")),
        ],
        &[("model", 40), ("person", 60)],
    );
    assert_eq!(time["events_without_a_time"], 1);
    assert_eq!(unsure(&time), ["commands", "model"]);
    assert_eq!(time["commands"][0]["calls_of_unknown_length"], 1);
    let words = world.prints(&["one"]);
    for said in ["40s, unsure", "1 event has no time"] {
        assert!(words.contains(said), "no {said} in: {words}");
    }

    let mut without_any = [typed("go on"), says("Done.")];
    without_any[0]["timestamp"] = json!("yesterday");
    let time = world.divides(&without_any, &[]);
    assert_eq!(time["events_without_a_time"], 2);
    assert!(
        world
            .prints(&["one"])
            .contains("how long it took is unknown")
    );
}

#[test]
fn what_ends_a_wait_says_whom_the_session_waited_for() {
    let world = World::new();
    let ended = || [timed(0, typed("go on")), timed(10, says("Done."))];
    let app = |text: &str| {
        let mut line = typed(text);
        line["isMeta"] = json!(true);
        line
    };
    for (goes_on, expected) in [
        (vec![timed(60, typed("more"))], vec![("person", 50)]),
        (
            vec![timed(60, typed("<command-name>/exit</command-name>"))],
            vec![("person", 50)],
        ),
        (
            vec![timed(60, told_that_ended("b1"))],
            vec![("to_be_woken", 50)],
        ),
        (
            vec![timed(60, app("Look again.")), timed(65, says("Same."))],
            vec![("to_be_woken", 50)],
        ),
    ] {
        world.session("one", &[&ended()[..], &goes_on].concat());
        let time = world.time_of("one");
        let waited: Vec<(&str, i64)> = parts(&time)
            .into_iter()
            .filter(|(part, _)| *part != "model")
            .collect();
        assert_eq!(waited, expected, "{goes_on:?}");
    }
}

#[test]
fn a_call_belongs_to_what_it_waits_for() {
    let world = World::new();
    let by_a_person = format!("{REFUSED} The tool use was rejected (eg. if it was a file edit).");
    for (call, result, part) in [
        (runs("c", "ls"), answered("c"), "commands"),
        (runs("c", "ls"), refused("c", &by_a_person), "person"),
        (
            calls("c", "AskUserQuestion", &json!({})),
            answered("c"),
            "person",
        ),
        (
            calls("c", "TaskOutput", &json!({"task_id": "b1"})),
            answered("c"),
            "to_be_woken",
        ),
        (
            calls("c", "mcp__wf__run_check", &json!({"check": "gate"})),
            answered("c"),
            "checks_and_jobs",
        ),
        (
            calls("c", "mcp__wf__ask_review", &json!({})),
            answered("c"),
            "checks_and_jobs",
        ),
        (
            calls("c", "mcp__wf__job", &json!({"id": 1})),
            answered("c"),
            "checks_and_jobs",
        ),
        (calls("c", "Grep", &json!({})), answered("c"), "other_tools"),
    ] {
        world.session(
            "one",
            &[
                timed(0, typed("go on")),
                timed(1, call.clone()),
                timed(2 * HOUR, result),
                timed(2 * HOUR + 1, says("Done.")),
            ],
        );
        let time = world.time_of("one");
        assert_eq!(time["parts"][part]["seconds"], 2 * HOUR - 1, "{call}");
        parts(&time);
    }
}

#[test]
fn time_that_nothing_in_the_transcript_explains_is_not_accounted_for() {
    let world = World::new();
    let died_in_a_call = [
        timed(0, typed("go on")),
        timed(5, runs("c0", "make all")),
        timed(5 + NIGHT, typed("are you there?")),
        timed(10 + NIGHT, says("Yes.")),
    ];
    let time = world.divides(&died_in_a_call, &[("model", 10), ("unaccounted", NIGHT)]);
    assert_eq!(time["commands"][0]["calls_of_unknown_length"], 1);
    world.divides(
        &[
            timed(0, typed("go on")),
            timed(NIGHT, says("The machine slept.")),
        ],
        &[("unaccounted", NIGHT)],
    );
}

#[test]
fn a_period_adds_up_its_sessions_and_lists_the_shapes_of_commands_by_time_without_their_values() {
    let world = World::new();
    let session = |command: &str, seconds: i64| {
        [
            timed(0, typed("go on")),
            timed(5, runs("c0", command)),
            timed(5 + seconds, answered("c0")),
            timed(6 + seconds, runs("c1", "ls")),
            timed(7 + seconds, answered("c1")),
        ]
    };
    world.session("one", &session("cd /w && cargo test -p hidden-name", 40));
    world.session("two", &session("cargo test -p other 2>&1 | tail -5", 60));
    let shown = world.shows(&EVER);
    assert_eq!(shown["sessions"].as_array().unwrap().len(), 2);
    let all = &shown["all"];
    assert_eq!(parts(all), [("commands", 102), ("model", 12)], "{all:#}");
    let first = &all["commands"][0];
    assert_eq!(shapes(all), [("cargo test -p <arg>", 100), ("ls", 2)]);
    assert_eq!(
        (&first["sessions"], &first["calls"]),
        (&json!(2), &json!(2))
    );
    let words = world.prints(&[&EVER[..], &["--limit", "1"]].concat());
    assert!(words.contains("and 1 more"), "{words}");
    assert!(!words.contains("hidden-name"), "{words}");

    let none = world.prints(&["--since", "1h"]);
    assert!(none.contains("looks further back"), "{none}");
    let unknown = world.ran(&["three"]);
    assert!(!unknown.status.success());
}

#[test]
fn a_codex_history_is_divided_alike() {
    let world = World::new();
    let line = |second: Option<i64>, kind: &str, payload: Value| {
        let mut line = json!({"type": kind, "payload": payload});
        if let Some(second) = second {
            line["timestamp"] = json!(at(second));
        }
        format!("{line}\n")
    };
    let item = |second: Option<i64>, item: Value, started: Option<i64>| {
        let started = started.map(|second| {
            let started: wf::Timestamp = at(second).parse().unwrap();
            started.as_millisecond()
        });
        let payload = json!({"type": "item_completed", "item": item, "started_at_ms": started});
        line(second, "event_msg", payload)
    };
    let asks = |second, text: &str| {
        let asked = json!({"type": "UserMessage", "content": [{"text": text}]});
        item(second, asked, None)
    };
    let says = |second, text: &str| {
        let said = json!({"type": "AgentMessage", "content": [{"text": text}]});
        item(second, said, None)
    };
    let ran = json!({
        "type": "CommandExecution", "id": "x1", "command": ["bash", "-lc", "make all"],
        "status": "completed", "exit_code": 0
    });
    let meta = json!({"id": "codex-one", "cwd": world.root(), "source": "cli"});
    let sessions = world.at("codex/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let history = [
        line(Some(0), "session_meta", meta),
        asks(Some(0), "go on"),
        item(Some(40), ran, Some(10)),
        says(Some(50), "Done."),
        asks(Some(80), "more"),
        says(None, "Done."),
        asks(Some(100), "thanks"),
    ];
    std::fs::write(sessions.join("rollout-one.jsonl"), history.concat()).unwrap();
    let time = world.time_of("codex-one");
    assert_eq!(
        parts(&time),
        [("commands", 30), ("model", 20), ("person", 50)]
    );
    assert_eq!(time["events_without_a_time"], 1);
    assert_eq!(unsure(&time), ["model", "person"]);
    assert_eq!(shapes(&time), [("make all", 30)]);
    let of_the_period = world.shows(&EVER);
    assert_eq!(of_the_period["sessions"][0]["session"], "codex-one");
}
