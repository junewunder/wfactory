#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use store::Store;
use test_services::command_in_world;
use tracker::{Tracker, UnitId};

fn run(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

fn wf(state_dir: &Path, args: &[&str]) -> String {
    let output = run(state_dir, args);
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn wf_json(state_dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&wf(state_dir, &[&["--json"], args].concat())).unwrap()
}

fn refused(state_dir: &Path, args: &[&str]) -> String {
    let output = run(state_dir, args);
    assert!(!output.status.success(), "wf {args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn shown(state_dir: &Path, id: &str) -> Value {
    wf_json(state_dir, &["tracker", "show", id])
}

fn units(state_dir: &Path) -> usize {
    let listed = wf_json(state_dir, &["tracker", "list"]);
    listed.as_array().unwrap().len()
}

const MEASURED: [&str; 14] = [
    "tracker",
    "add",
    "Measure the parser",
    "--body",
    "Time it on the large file.",
    "--kind",
    "measure",
    "--payload",
    r#"{"module":"parser","runs":5}"#,
    "--label",
    "slow",
    "--priority",
    "-2",
    "--key=measure/parser",
];

#[test]
fn a_unit_like_a_dropped_one_is_queued_with_only_the_title_changed_and_each_names_the_other() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf(state, &MEASURED);
    wf(state, &["tracker", "drop", "1", "--note", "not now"]);

    let changed = "Measure the parser again";
    let told = wf(state, &["tracker", "add", changed, "--like", "1"]);
    for line in [
        "added unit 2: Measure the parser again",
        "made like unit 1 \"Measure the parser\" (dropped)",
        "its key measure/parser was not copied",
    ] {
        assert!(told.contains(line), "{line} in {told}");
    }

    let (earlier, made) = (shown(state, "1"), shown(state, "2"));
    assert_eq!(made["unit"]["title"], changed);
    assert_eq!(made["unit"]["state"], "queued");
    for same in ["body", "kind", "payload", "labels", "priority"] {
        assert_eq!(made["unit"][same], earlier["unit"][same], "{same}");
    }
    assert_eq!(made["unit"]["key"], Value::Null);
    assert_eq!(made["made_like"]["id"], 1);
    assert_eq!(earlier["made_from"][0]["id"], 2);
    assert_eq!(earlier["unit"]["state"], "dropped");
    let says = |id: &str, line: &str| {
        let human = wf(state, &["tracker", "show", id]);
        assert!(human.contains(line), "{line} in {human}");
    };
    says("2", "made like unit 1 \"Measure the parser\" (dropped)");
    says(
        "1",
        "unit 2 \"Measure the parser again\" (queued) was made like it",
    );
}

#[test]
fn a_unit_like_one_that_was_worked_starts_from_the_branch_with_no_attempts_or_needs() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let now = Timestamp::from_second(1_700_000_000).unwrap();
    let old_start = "a".repeat(40);
    let mut store = Store::open(&state.join("state.db"), wf::uuid_v7(now)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let blocker = tracker.add("Lay the ground", "", "unit", now).unwrap();
    let ttl = SignedDuration::from_mins(5);
    tracker.claim("lane", ttl, now).unwrap().unwrap();
    tracker.finish(blocker, 1, "", now).unwrap();
    let worked = tracker
        .add_unit(
            &wf::NewUnit {
                title: "Carry it on",
                kind: "unit",
                starts_from: Some(&old_start),
                needs: &[wf::On::Unit(blocker)],
                ..wf::NewUnit::default()
            },
            now,
        )
        .unwrap();
    tracker.claim("lane", ttl, now).unwrap().unwrap();
    tracker.finish(worked, 1, "", now).unwrap();
    assert_eq!(worked, UnitId(2));
    drop(store);

    let added = wf_json(state, &["tracker", "add", "--like", "2"]);
    assert_eq!(added["id"], 3);
    assert_eq!(added["like"]["state"], "done");
    assert_eq!(added["like"].get("key_not_copied"), None);
    let (earlier, made) = (shown(state, "2"), shown(state, "3"));
    assert_eq!(earlier["unit"]["starts_from"], old_start.as_str());
    assert_eq!(earlier["unit"]["attempt"], 1);
    assert_eq!(made["unit"]["title"], "Carry it on");
    assert_eq!(made["unit"]["starts_from"], Value::Null);
    assert_eq!(made["unit"]["attempt"], 0);
    assert_eq!(made["needs"], json!([]));
    assert_eq!(made["transitions"], json!([]));
}

#[test]
fn each_flag_given_replaces_its_part_and_a_label_is_added() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf(state, &MEASURED);
    let given = [
        "tracker",
        "add",
        "--like",
        "1",
        "--body=",
        "--kind",
        "review",
        "--payload",
        r#"{"module":"lexer"}"#,
        "--label",
        "gpu",
        "--label",
        "slow",
        "--priority",
        "0",
        "--key",
        "measure/lexer",
    ];
    wf(state, &given);
    let made = &shown(state, "2")["unit"];
    assert_eq!(made["title"], "Measure the parser");
    assert_eq!(made["body"], "");
    assert_eq!(made["kind"], "review");
    assert_eq!(made["payload"], json!({"module": "lexer"}));
    assert_eq!(made["labels"], json!(["gpu", "slow"]));
    assert_eq!(made["priority"], 0);
    assert_eq!(made["key"], "measure/lexer");
}

#[test]
fn a_payload_or_label_that_does_not_read_an_unknown_unit_and_a_missing_title_add_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf(state, &MEASURED);
    for (args, why) in [
        (
            &["tracker", "add", "--like", "1", "--payload", "{nope"][..],
            "--payload",
        ),
        (
            &["tracker", "add", "--like", "1", "--label", "Big"],
            "--label",
        ),
        (&["tracker", "add", "--like", "9"], "unit 9: no such unit"),
        (&["tracker", "add"], "<TITLE>"),
    ] {
        let told = refused(state, args);
        assert!(told.contains(why), "{why} in {told}");
    }
    assert_eq!(units(state), 1);
}

#[test]
fn a_unit_made_from_an_issue_is_refused_with_a_command_that_queues_the_issue_again() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let title = "Don't greet $USER twice";
    let body = "Fix the parser.\n\n- It doesn't read `$HOME`\n- To see it, run: wf \"now\"\n";
    let payload = r#"{"number":7,"repo":"o/r"}"#;
    wf(
        state,
        &[
            "tracker",
            "add",
            title,
            "--body",
            body,
            "--kind",
            "issue",
            "--key",
            "github:o/r#7",
            "--payload",
            payload,
            "--label",
            "ready",
            "--priority",
            "-3",
        ],
    );
    wf(state, &["tracker", "drop", "1", "--note", "not now"]);
    let told = refused(state, &["tracker", "add", "--like", "1"]);
    assert!(
        told.contains("unit 1 was made from the GitHub issue github:o/r#7"),
        "{told}"
    );
    assert_eq!(units(state), 1);

    let (_, command) = told.trim_end().split_once("run: ").unwrap();
    let ran = command_in_world("sh", state)
        .args(["-c", &format!("\"$WF\" {command}")])
        .env("WF", env!("CARGO_BIN_EXE_wf-without-guides"))
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{command}: {ran:?}");
    let (earlier, again) = (shown(state, "1"), shown(state, "2"));
    assert_eq!(again["unit"]["state"], "queued");
    assert_eq!(again["unit"]["body"], body);
    for same in [
        "title", "body", "kind", "key", "payload", "labels", "priority",
    ] {
        assert_eq!(again["unit"][same], earlier["unit"][same], "{same}");
    }
}
