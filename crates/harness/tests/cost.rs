#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use test_services::command_in_world;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::Tracker;

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts --since back from its own clock, so the test dates its rows by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

#[test]
fn the_factory_has_the_cost_command_and_prints_its_reports_for_people_and_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir(&state_dir).unwrap();
    let mut store = Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let then = now();
    let unit = tracker.add("Greet the world", "", "issue", then).unwrap();
    let claim = tracker
        .claim("lane", SignedDuration::from_hours(1), then)
        .unwrap()
        .unwrap();
    tracker
        .escalate(unit, claim.attempt, "cannot", then)
        .unwrap();
    drop(store);
    let cost = |args: &[&str]| {
        let ran = command_in_world(env!("CARGO_BIN_EXE_wfactory"), dir.path())
            .arg("cost")
            .args(args)
            .current_dir(dir.path())
            .env("WF_STATE_DIR", &state_dir)
            .env("WF_USAGE_FILE", dir.path().join("usage.json"))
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
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let human = cost(&["units", "--since", "7d"]);
    assert!(
        human.contains("landed: no units") && human.contains(&format!("Greet the world ({unit})")),
        "{human}"
    );
    let json: serde_json::Value = serde_json::from_str(&cost(&["units", "--json"])).unwrap();
    let ended = &json["ended_without_landing"];
    assert_eq!(ended["units"][0]["title"], "Greet the world");
    assert_eq!(ended["units"][0]["attempts_counted"], 1);
    assert_eq!(ended["totals"]["total"]["sessions"], 0);
    assert_eq!(json["landed"]["units"], serde_json::json!([]));
    let human = cost(&["summary", "--since", "7d"]);
    assert!(human.starts_with("nothing landed since "), "{human}");
    let json: serde_json::Value = serde_json::from_str(&cost(&["summary", "--json"])).unwrap();
    assert_eq!(json["spent"]["sessions"], 0);
    assert!(json.get("per_landed_change").is_none(), "{json}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&cost(&["forecast", "--json"])).unwrap(),
        serde_json::json!({"windows": []})
    );
    let week = lane::RateLimits {
        five_hour: None,
        seven_day: Some(lane::Window {
            used_percent: 40,
            resets_at: Timestamp::from_second(4_000_000_000).unwrap(),
            refused: false,
        }),
    };
    let read_at = Timestamp::from_second(1_700_000_000).unwrap();
    let file = dir.path().join("usage.json");
    lane::take_reading(lane::Plan::Claude, &file, &week, read_at, read_at).unwrap();
    let human = cost(&["forecast"]);
    assert!(
        human.contains("claude") && human.contains("40%") && human.contains("too little data"),
        "{human}"
    );
}
