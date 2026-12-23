#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{NewUnit, Tracker};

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
    let spent = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_wfactory"))
            .args(["spent", "unit"])
            .args(args)
            .current_dir(state.path())
            .env("WF_STATE_DIR", state.path())
            .env("WF_GITHUB_FILE", state.path().join("github.json"))
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .output()
            .unwrap()
    };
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
