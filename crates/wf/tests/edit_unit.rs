#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use serde_json::{Value, json};
use test_services::command_in_world;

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

fn refused(state_dir: &Path, args: &[&str]) -> String {
    let output = run(state_dir, args);
    assert!(!output.status.success(), "wf {args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn shown(state_dir: &Path) -> Value {
    serde_json::from_str(&wf(state_dir, &["--json", "tracker", "show", "1"])).unwrap()
}

const OLD: &str = "Fold it once.\nThen stop.";
const NEW: &str = "Fold it twice.\n";

#[test]
fn show_has_the_new_text_and_the_old_one_in_the_history_and_the_same_text_again_is_no_edit() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let file = state.join("body.md");
    std::fs::write(&file, NEW).unwrap();
    let edit = [
        "tracker",
        "edit",
        "1",
        "--title=Fold the map",
        "--body-file",
        file.to_str().unwrap(),
        "--note",
        "miscounted",
    ];
    wf(state, &["tracker", "add", "Fold", "--body", OLD]);
    let told = wf(state, &edit);
    assert!(told.contains("title and body changed"), "{told}");

    let after = shown(state);
    assert_eq!(after["unit"]["title"], "Fold the map");
    assert_eq!(after["unit"]["body"], NEW);
    let [moved] = after["transitions"].as_array().unwrap().as_slice() else {
        panic!("{after}");
    };
    assert_eq!(moved["event"], "edit");
    assert_eq!(moved["note"], "miscounted");
    assert_eq!(moved["was"], json!({"title": "Fold", "body": OLD}));
    let human = wf(state, &["tracker", "show", "1"]);
    let (_, before) = human.split_once("before the edit at ").unwrap();
    assert!(
        before.contains(&format!("title: Fold\nbody:\n{OLD}")),
        "{human}"
    );

    let again = wf(state, &edit);
    assert!(again.contains("nothing to change"), "{again}");
    assert_eq!(shown(state), after);
}

#[test]
fn a_payload_an_issues_unit_an_unread_file_and_no_change_at_all_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf(state, &["tracker", "add", "Fold", "--body", OLD]);
    wf(
        state,
        &["tracker", "add", "Air it", "--key", "github:o/r#7"],
    );
    let before = shown(state);
    for (args, says) in [
        (
            &["1", "--body", NEW, "--payload", r#"{"runs":5}"#][..],
            r#"tracker add --like 1 --payload '{"runs":5}'"#,
        ),
        (&["2", "--body", NEW], "gh issue edit 7 --repo o/r"),
        (&["1", "--body-file", "/no/such/file"], "/no/such/file"),
        (&["1", "--note", "why"], "--title"),
        (&["1", "--body", NEW, "--body-file", "x"], "--body-file"),
    ] {
        let told = refused(state, &[&["tracker", "edit"], args].concat());
        assert!(told.contains(says), "{says} in {told}");
    }
    assert_eq!(shown(state), before);
}
