#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use test_services::command_in_world;
use tracker::{NewUnit, Tracker};

fn spent(state: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wfactory"), state)
        .arg("spent")
        .args(args)
        .current_dir(state)
        .env("WF_STATE_DIR", state)
        .env("WF_GITHUB_FILE", state.join("github.json"))
        .env_remove("WFACTORY_CODEX_MODEL")
        .env_remove("WFACTORY_CODEX_SHARE")
        .env_remove("WFACTORY_CODEX_REVIEWS")
        .env_remove("WFACTORY_CLAUDE_EFFORT")
        .env_remove("WFACTORY_CODEX_EFFORT")
        .env_remove("WFACTORY_RED_BASE")
        .env_remove("WFACTORY_CHOSEN_TESTS")
        .env_remove("WFACTORY_SECOND_ARM")
        .env_remove("WFACTORY_SECOND_ARM_SHARE")
        .output()
        .unwrap()
}

#[test]
fn the_factory_says_where_a_units_time_went_and_what_jobs_took() {
    let state = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &state.path().join(wf::DATABASE_FILE),
        uuid::Uuid::from_u128(1),
    )
    .unwrap();
    let mut tracker = Tracker::new(&mut store);
    let then = Timestamp::from_second(1_700_000_000).unwrap();
    let later = then.checked_add(SignedDuration::from_mins(90)).unwrap();
    for (key, title) in [("toy#1", "Greet the world"), ("toy#2", "Say goodbye")] {
        let new = NewUnit {
            title,
            kind: "issue",
            ..NewUnit::default()
        };
        tracker.ensure(key, &new, then).unwrap();
    }
    let claim = tracker
        .claim("lane", SignedDuration::from_hours(2), then)
        .unwrap()
        .unwrap();
    tracker
        .finish(claim.unit.id, claim.attempt, "done", later)
        .unwrap();
    let sql = store.sql().unwrap();
    let in_every_period = Timestamp::from_second(4_000_000_000).unwrap();
    for (id, tag, command, minutes) in [
        (1, Some("t1.a1.s1"), "tests", 20),
        (2, None, "lint", 30),
        (3, None, "old", 90),
    ] {
        let ended = match command {
            "old" => then,
            _ => in_every_period,
        };
        let launched = ended
            .checked_sub(SignedDuration::from_mins(minutes))
            .unwrap();
        sql.execute(
            "INSERT INTO job (id, name, tag, state, spec, launched_at, ended_at)
             VALUES (?1, ?1, ?2, 'exited', json_object('command', json_array(?3)), ?4, ?5)",
            rusqlite::params![
                id,
                tag,
                command,
                launched.as_millisecond(),
                ended.as_millisecond()
            ],
        )
        .unwrap();
    }
    sql.execute(
        "INSERT INTO job_memory (job, minute, most) SELECT 1, ended_at / 60000, 60 << 30 FROM job WHERE id = 1",
        [],
    )
    .unwrap();
    drop(store);
    let spent = |args: &[&str]| spent(state.path(), args);
    let said = |args: &[&str]| {
        let ran = spent(args);
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let by_id = said(&["unit", "1"]);
    assert!(
        by_id.starts_with("Greet the world (unit 1) is done: 1h 30m from its first claim"),
        "{by_id}"
    );
    assert_eq!(said(&["unit", "toy#1"]), by_id);
    assert_eq!(
        said(&["unit", "toy#2"]).trim(),
        "Say goodbye (unit 2) was never claimed"
    );
    let json: serde_json::Value =
        serde_json::from_str(&said(&["unit", "toy#1", "--json"])).unwrap();
    assert_eq!(json["wall_ms"], 90 * 60 * 1000);
    assert_eq!(json["parts"]["unaccounted_ms"], json["wall_ms"]);
    let unknown = spent(&["unit", "toy#3"]);
    assert!(!unknown.status.success());
    let why = String::from_utf8(unknown.stderr).unwrap();
    assert!(why.contains("no unit has the key \"toy#3\""), "{why}");

    let names = |args: &[&str], of: &str| -> Vec<String> {
        let args = [&["jobs", "--json"], args].concat();
        let json: serde_json::Value = serde_json::from_str(&said(&args)).unwrap();
        let name = if of == "units" { "title" } else { "name" };
        json[of]
            .as_array()
            .unwrap()
            .iter()
            .map(|spent| spent[name].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&[], "jobs"), ["old", "lint", "tests"]);
    assert_eq!(names(&["--since", "2h"], "jobs"), ["lint", "tests"]);
    assert_eq!(names(&["--by", "memory"], "jobs"), ["tests", "old", "lint"]);
    for by in [
        &["--by", "unit"][..],
        &["--by", "unit", "--by", "memory"][..],
    ] {
        assert_eq!(names(by, "units"), ["Greet the world"]);
    }
    for (args, refusal) in [
        (
            &["--by", "overseer", "jobs"][..],
            "its --by takes time, memory, unit, not overseer",
        ),
        (
            &["--by", "overseer", "unit", "1"][..],
            "takes no --by overseer",
        ),
    ] {
        let refused = spent(args);
        assert!(!refused.status.success(), "{refused:?}");
        let why = String::from_utf8(refused.stderr).unwrap();
        assert!(why.contains(refusal), "{why}");
    }
    for (args, periods) in [
        (&["trend"][..], ["LAST 3h", "THE 24h BEFORE"]),
        (
            &["trend", "--since", "90m", "--before", "2d"][..],
            ["LAST 1h 30m", "THE 48h BEFORE"],
        ),
    ] {
        let told = said(args);
        let header = told.lines().next().unwrap();
        assert!(
            periods.iter().all(|period| header.contains(period)),
            "{told}"
        );
        assert!(told.contains("none landed"), "{told}");
    }
    let two_ranks = spent(&["jobs", "--by", "time", "--by", "memory"]);
    assert!(!two_ranks.status.success());
    let why = String::from_utf8(two_ranks.stderr).unwrap();
    assert!(why.contains("give --by time or --by memory"), "{why}");
}

#[test]
fn the_factory_counts_an_open_lane_to_now_only_while_the_lane_holds_its_name() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path();
    let mut store = Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::from_u128(1)).unwrap();
    Tracker::new(&mut store)
        .add(
            "Greet the world",
            "",
            "issue",
            Timestamp::from_second(1_700_000_000).unwrap(),
        )
        .unwrap();
    drop(store);
    let lanes = |args: &[&str]| -> serde_json::Value {
        let ran = spent(state, &[&["lanes", "--json"], args].concat());
        assert!(ran.status.success(), "{ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    };
    let hour_ms = 60 * 60 * 1000;
    let none = lanes(&[]);
    assert_eq!(none["period_ms"], 24 * hour_ms);
    assert_eq!(none["lanes"], serde_json::json!([]));
    rusqlite::Connection::open(wf::log_path(state))
        .unwrap()
        .execute_batch(
            r#"INSERT INTO span (id, invocation, name, target, fields, opened_at)
               SELECT 1000, 'lane', 'cmd', 'fixture', '{}', CAST(unixepoch('subsec') * 1000000 AS INTEGER) - 3600000000;
               INSERT INTO span (parent, invocation, name, target, fields, opened_at, closed_at)
               SELECT id, invocation, 'lane', 'fixture', '{"holder":"lane-1"}', opened_at, opened_at FROM span WHERE id = 1000;"#,
        )
        .unwrap();
    let held = lane::hold_name(state, "lane-1").unwrap();
    let alive = lanes(&["--since", "2h"]);
    let idle = alive["lanes"][0]["parts"]["idle_ms"]["no_reason"]
        .as_i64()
        .unwrap();
    assert!((hour_ms..hour_ms * 3 / 2).contains(&idle), "{alive}");
    assert_eq!(alive["faults"][0]["lane"], "lane-1");
    assert_eq!(alive["faults"][0]["units"][0]["title"], "Greet the world");
    drop(held);
    let gone = lanes(&["--since", "2h"]);
    assert_eq!(gone["lanes"][0]["parts"]["not_running_ms"], 2 * hour_ms);
    assert_eq!(gone["faults"], serde_json::json!([]));
}

#[test]
fn the_factory_says_how_much_of_the_machine_the_open_run_used_and_changes_nothing() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path();
    let mut store = Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::from_u128(1)).unwrap();
    let no_run = spent(state, &["machine"]);
    assert!(!no_run.status.success());
    let why = String::from_utf8(no_run.stderr).unwrap();
    assert!(why.contains("name one with --since"), "{why}");
    let up = tracker::Up {
        lanes: Some(3),
        ..tracker::Up::default()
    };
    let started = Timestamp::from_second(1_700_000_000).unwrap();
    tracker::Runs::new(&mut store).up(&up, started).unwrap();
    let ran = spent(state, &["machine", "--json"]);
    assert!(ran.status.success(), "{ran:?}");
    let json: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(json["run"], 1);
    assert_eq!(json["from"], started.to_string());
    assert_eq!(json["memory"]["highest_bytes"], serde_json::Value::Null);
    let total = json["machine"]["total"]["bytes"].as_u64().unwrap();
    let reserve = json["machine"]["reserve_bytes"].as_u64().unwrap();
    assert_eq!(
        json["machine"]["for_jobs_bytes"],
        total.saturating_sub(reserve)
    );
    let since = spent(state, &["machine", "--since", "2h"]);
    let told = String::from_utf8(since.stdout).unwrap();
    assert!(
        told.contains("Only this factory's jobs are counted"),
        "{told}"
    );
    let open = tracker::Runs::new(&mut store).open_run().unwrap().unwrap();
    assert_eq!(open.lanes, 3);
}
