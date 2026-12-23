#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use serde_json::{Value, json};
use support::World;
use tracing_subscriber::layer::SubscriberExt;

const LANDED: &str = "4f2a9c1d7e4f2a9c1d7e4f2a9c1d7e4f2a9c1d7e";

type Call<'a> = (&'a str, Value);

fn world() -> World {
    let world = World::new();
    let cases = world.repo().join("cases");
    std::fs::create_dir_all(&cases).unwrap();
    std::fs::write(
        cases.join("greet.toml"),
        format!(
            "title = 'Greet the world'\nunit = 'issue:7'\ngoal = 'issue:7'\nattempt = 1\nbase = '{}'\nlanded = '{LANDED}'\nsplit = 'held-out'\n",
            "1".repeat(40)
        ),
    )
    .unwrap();
    world
}

fn log(world: &World, sessions: &[(i64, u32, &[Call<'_>])]) {
    let state_dir = world.at("state");
    let (layer, guard) = logdb::open(&wf::log_path(&state_dir), String::from("test"), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for ((unit, attempt, calls), job) in sessions.iter().zip(10..) {
            let printed: Vec<String> = calls
                .iter()
                .map(|(tool, input)| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": tool, "input": input}
                    ]}})
                    .to_string()
                })
                .collect();
            let unit = tracker::UnitId(*unit);
            lane::log_session_ended(&lane::SessionEnded {
                unit,
                attempt: *attempt,
                effect: job,
                job: wf::JobId(job),
                workspace: &lane::work_tree(&state_dir, unit, *attempt),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&printed.join("\n")),
            });
        }
    });
    drop(guard);
}

fn leaks(world: &World, unit: &str, attempt: &str) -> (Option<i32>, Value, String) {
    let args = [
        "case",
        "leaks",
        "greet",
        "--unit",
        unit,
        "--attempt",
        attempt,
    ];
    let words = world.usual(&args).output().unwrap();
    let json = world
        .usual(&[&["--json"], &args[..]].concat())
        .output()
        .unwrap();
    assert_eq!(words.status.code(), json.status.code());
    (
        json.status.code(),
        serde_json::from_slice(&json.stdout).unwrap_or_else(|_| panic!("{json:?}")),
        String::from_utf8(words.stdout).unwrap(),
    )
}

fn of_named_tools_alone(calls: &[Call<'_>]) -> Vec<usize> {
    let reaches = [
        lane::served_name(lane::GITHUB_READ_TOOL),
        String::from("WebFetch"),
    ];
    (1..)
        .zip(calls)
        .filter(|(_, (tool, _))| reaches.iter().any(|name| name == tool))
        .map(|(n, _)| n)
        .collect()
}

fn in_tree(world: &World, unit: i64, path: &str) -> String {
    lane::work_tree(&world.at("state"), tracker::UnitId(unit), 1)
        .join(path)
        .display()
        .to_string()
}

fn within(at: &Path, path: &str) -> String {
    at.join(path).display().to_string()
}

#[test]
fn each_call_past_the_take_is_listed_with_its_reason_and_one_in_its_tree_is_not() {
    let world = world();
    let fixed = within(&world.repo(), "src/greet.rs");
    let calls = [
        (
            "Read",
            json!({"file_path": in_tree(&world, 3, "src/greet.rs")}),
        ),
        (
            "mcp__wf__github_read",
            json!({"kind": "issue", "number": 7}),
        ),
        (
            "Bash",
            json!({"command": "cd src && gh issue view 7 | head"}),
        ),
        (
            "Bash",
            json!({"command": "curl -s https://github.com/o/r/pull/8.diff"}),
        ),
        ("Read", json!({"file_path": fixed})),
        (
            "Bash",
            json!({"command": format!("git show {}", &LANDED[..10])}),
        ),
        ("Bash", json!({"command": "cargo test"})),
    ];
    log(&world, &[(3, 1, &calls)]);
    let (code, answer, words) = leaks(&world, "3", "1");
    assert_eq!(code, Some(1), "{words}");
    assert_eq!(answer["answer"], "leaked");
    assert_eq!(answer["calls"], 7);
    let listed: Vec<(u64, String)> = answer["leaks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|leak| {
            let reasons: Vec<&str> = leak["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|reason| reason.as_str().unwrap())
                .collect();
            (leak["n"].as_u64().unwrap(), reasons.join("; "))
        })
        .collect();
    assert_eq!(
        listed,
        [
            (2, String::from("calls github_read")),
            (3, String::from("runs gh")),
            (4, String::from("names a GitHub address")),
            (5, format!("names {fixed}, in the factory's checkout")),
            (6, String::from("names the landed revision")),
        ]
    );
    for (n, reason) in &listed {
        assert!(
            words.contains(&format!("call {n}, ")) && words.contains(reason),
            "{words}"
        );
    }
    assert_eq!(
        of_named_tools_alone(&calls),
        [2],
        "a detector of tool names alone sees neither the gh inside Bash nor the read by its path"
    );
}

#[test]
fn a_session_that_stayed_in_its_tree_is_clean_whatever_other_sessions_did() {
    let world = world();
    let gh = ("Bash", json!({"command": "gh issue view 7"}));
    let stayed = [
        (
            "Bash",
            json!({"command": "cd src && grep -rn github.com .. && git status"}),
        ),
        (
            "Edit",
            json!({"file_path": in_tree(&world, 3, "src/greet.rs"), "old_string": "a", "new_string": "https://github.com/o/r"}),
        ),
        (
            "Read",
            json!({"file_path": within(&world.at("state"), "cases/greet/given.json")}),
        ),
        ("Bash", json!({"command": "cargo test 2>&1 | tail -5"})),
    ];
    log(
        &world,
        &[
            (3, 1, &stayed),
            (3, 2, std::slice::from_ref(&gh)),
            (4, 1, std::slice::from_ref(&gh)),
        ],
    );
    let (code, answer, words) = leaks(&world, "3", "1");
    assert_eq!(
        (code, &answer["answer"]),
        (Some(0), &json!("clean")),
        "{words}"
    );
    assert_eq!(answer["leaks"], json!([]));
    assert_eq!(leaks(&world, "3", "2").0, Some(1));
}

#[test]
fn a_session_with_no_logged_calls_is_unknown_and_never_clean() {
    let world = world();
    log(&world, &[(3, 1, &[])]);
    for (unit, attempt) in [("3", "1"), ("3", "2"), ("9", "1")] {
        let (code, answer, words) = leaks(&world, unit, attempt);
        assert_eq!(code, Some(75), "{words}");
        assert_eq!(answer["answer"], "unknown");
        assert!(words.starts_with("unknown: no calls are logged"), "{words}");
    }
}

#[test]
fn a_call_the_log_cut_short_is_counted() {
    let world = world();
    let long = format!("cargo test {}", "x".repeat(lane::BASH_COMMAND_CHARS));
    log(&world, &[(3, 1, &[("Bash", json!({"command": long}))])]);
    let (code, answer, words) = leaks(&world, "3", "1");
    assert_eq!((code, &answer["calls_cut"]), (Some(0), &json!(1)));
    assert!(words.contains("1 of the calls were cut short"), "{words}");
}
