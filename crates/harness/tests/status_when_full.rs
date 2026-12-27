#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use support::{World, answers, has_a_running_lane, logged, succeeds};
use test_services::command_in_world;

const IN_TIME: Duration = Duration::from_secs(20);
const IGNORE_FILE: &str = ".gitignore";
const NO_FILE_MAY_BE_WRITTEN: &str = "trap '' XFSZ; ulimit -f 0; exec \"$@\"";

fn with_no_room(world: &World, command: &Command) -> Command {
    let mut limited = command_in_world("sh", &world.at(""));
    limited
        .args(["-c", NO_FILE_MAY_BE_WRITTEN, "sh"])
        .arg(command.get_program())
        .args(command.get_args())
        .current_dir(command.get_current_dir().unwrap());
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => limited.env(name, value),
            None => limited.env_remove(name),
        };
    }
    limited
}

fn with_a_lane_whose_end_is_not_recorded() -> World {
    let world = World::new();
    support::make_an_empty_state(&world.at("state"));
    answers(world.usual(&["--json", "status"]));
    std::fs::remove_file(world.at("state").join(IGNORE_FILE)).unwrap();
    let long_ago = jiff::Timestamp::from_second(1_700_000_000).unwrap();
    has_a_running_lane(&world.at("state"), long_ago);
    world
}

fn held_open(database: &Path) -> rusqlite::Connection {
    let held = rusqlite::Connection::open(database).unwrap();
    held.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
        .unwrap();
    held
}

fn parts_not_written(shown: &Value) -> Vec<&str> {
    shown["not_written"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["part"].as_str().unwrap())
        .collect()
}

fn answers_and_says_what_could_not_be_written(world: &World) {
    let state = world.at("state");
    let logged_before = logged(&state, "status.observed").len();

    let began = os::call_began();
    let shown = answers(with_no_room(world, &world.usual(&["--json", "status"])));
    let took = began.elapsed();
    assert!(
        took < IN_TIME,
        "status took {took:?}: a database busy for {:?} may be one it holds open itself, so read from the store status has open: {shown:#}",
        os::SQLITE_BUSY_FOR
    );
    assert_eq!(shown["faults"][0]["key"], "low_disk", "{shown:#}");
    assert_eq!(shown["needs_the_owner"]["low_disk"], true, "{shown:#}");
    assert_eq!(parts_not_written(&shown), ["log", "state"], "{shown:#}");
    assert_eq!(shown["disk"]["reading"], "known", "{shown:#}");
    assert_eq!(shown["lanes"][0]["lane"], "lane-1", "{shown:#}");
    assert_eq!(shown["lanes"][0]["running"], false, "{shown:#}");

    let output = succeeds(with_no_room(world, &world.usual(&["status"])));
    let warned = String::from_utf8(output.stderr).unwrap();
    assert!(
        warned.contains("warning: git may add or clean away the state directory"),
        "{warned}"
    );
    assert!(!state.join(IGNORE_FILE).exists(), "half a file would stay");
    let text = String::from_utf8(output.stdout).unwrap();
    let after = |start: &str| text.split_once(start).map(|(_, rest)| rest.trim_start());
    assert!(
        after("waits on the operator:\n").is_some_and(|rest| rest.starts_with("disk at")),
        "{text}"
    );
    assert!(
        after("\nfaults:\n").is_some_and(|rest| rest.starts_with("low_disk since")),
        "{text}"
    );
    assert!(text.contains("  the log could not be written ("), "{text}");
    assert!(text.contains("\n  lane-1: down"), "{text}");
    assert_eq!(logged(&state, "status.observed").len(), logged_before);
}

fn records_the_end_once_there_is_room(world: &World) {
    let shown = answers(world.usual(&["--json", "status"]));
    assert!(shown["not_written"].is_null(), "{shown:#}");
    assert!(world.at("state").join(IGNORE_FILE).exists());
    assert_eq!(shown["lanes"][0]["running"], false, "{shown:#}");
    let ends: i64 = held_open(&world.at("state").join(wf::DATABASE_FILE))
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'job'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ends, 1);
}

#[test]
fn status_answers_from_a_store_other_processes_hold_open_that_cannot_grow() {
    let world = with_a_lane_whose_end_is_not_recorded();
    let state = world.at("state");
    let held = [state.join(wf::DATABASE_FILE), wf::log_path(&state)].map(|path| held_open(&path));
    answers_and_says_what_could_not_be_written(&world);
    drop(held);
    records_the_end_once_there_is_room(&world);
}

#[test]
fn status_answers_from_a_store_nobody_holds_open_that_cannot_grow() {
    let world = with_a_lane_whose_end_is_not_recorded();
    answers_and_says_what_could_not_be_written(&world);
    records_the_end_once_there_is_room(&world);
}
