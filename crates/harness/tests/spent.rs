#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Output;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use test_services::command_in_world;
use tracker::{NewUnit, Tracker};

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
    let spent = |args: &[&str]| -> Output {
        command_in_world(env!("CARGO_BIN_EXE_wfactory"), state.path())
            .arg("spent")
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
    assert!(why.contains("no unit has the id or key toy#3"), "{why}");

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
    let two_ranks = spent(&["jobs", "--by", "time", "--by", "memory"]);
    assert!(!two_ranks.status.success());
    let why = String::from_utf8(two_ranks.stderr).unwrap();
    assert!(why.contains("give --by time or --by memory"), "{why}");
}
