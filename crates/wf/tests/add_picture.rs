#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use serde_json::Value;
use test_services::command_in_world;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe button, cut off";

fn wf(state: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf"), state)
        .args(args)
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap()
}

fn answered(state: &Path, args: &[&str]) -> Value {
    let output = wf(state, &[&["--json"], args].concat());
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn a_picture_is_copied_into_the_state_directory_and_linked_in_the_body_also_of_a_unit_like_it() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let file = temp.path().join("Save [cut] off.jpeg");
    std::fs::write(&file, PNG).unwrap();
    let file = file.to_str().unwrap();
    let words = ["tracker", "add", "Mend it", "--body", "Look.", "--picture"];
    answered(&state, &[&words[..], &[file]].concat());
    std::fs::remove_file(file).unwrap();
    answered(&state, &["tracker", "add", "Mend it again", "--like", "1"]);
    for id in ["1", "2"] {
        let shown = answered(&state, &["tracker", "show", id]);
        let body = shown["unit"]["body"].as_str().unwrap();
        let kept = body
            .strip_prefix("Look.\n\n![Save  cut  off](wf-picture:")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or_else(|| panic!("{body}"));
        assert!(kept.ends_with(".png"), "named by its bytes: {kept}");
        let copy = state.join(lane::PICTURES_DIR).join(kept);
        assert_eq!(std::fs::read(copy).unwrap(), PNG);
    }
}

#[test]
fn a_file_that_is_no_picture_or_not_there_adds_no_unit() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let text = temp.path().join("notes.png");
    std::fs::write(&text, "not a picture").unwrap();
    let missing = temp.path().join("missing.png");
    for (file, why) in [(&text, "first bytes"), (&missing, "No such file")] {
        let file = file.to_str().unwrap();
        let output = wf(&state, &["tracker", "add", "Mend it", "--picture", file]);
        assert!(!output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        for part in [file, why, "nothing was added"] {
            assert!(said.contains(part), "{part} in {said}");
        }
    }
    assert_eq!(
        answered(&state, &["tracker", "list"]),
        serde_json::json!([])
    );
}
