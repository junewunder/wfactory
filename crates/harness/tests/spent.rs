#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{NewUnit, Tracker};

fn spent(state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wfactory"))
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
        .output()
        .unwrap()
}

#[test]
fn the_factory_says_where_a_units_time_went_by_its_id_or_its_key() {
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
    drop(store);
    let spent = |args: &[&str]| spent(state.path(), &[&["unit"], args].concat());
    let said = |args: &[&str]| {
        let ran = spent(args);
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let by_id = said(&["1"]);
    assert!(
        by_id.starts_with("Greet the world (unit 1) is done: 1h 30m from its first claim"),
        "{by_id}"
    );
    assert_eq!(said(&["toy#1"]), by_id);
    assert_eq!(
        said(&["toy#2"]).trim(),
        "Say goodbye (unit 2) was never claimed"
    );
    let json: serde_json::Value = serde_json::from_str(&said(&["toy#1", "--json"])).unwrap();
    assert_eq!(json["wall_ms"], 90 * 60 * 1000);
    assert_eq!(json["parts"]["unaccounted_ms"], json["wall_ms"]);
    let unknown = spent(&["toy#3"]);
    assert!(!unknown.status.success());
    let why = String::from_utf8(unknown.stderr).unwrap();
    assert!(why.contains("no unit has the id or key toy#3"), "{why}");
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
