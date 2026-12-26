#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use serde_json::Value;
use test_services::command_in_world;

fn run(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .env("TZ", "UTC0")
        .output()
        .unwrap()
}

fn wf(state_dir: &Path, args: &[&str]) -> String {
    let output = run(state_dir, args);
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn shown(state_dir: &Path) -> Value {
    serde_json::from_str(&wf(state_dir, &["--json", "tracker", "show", "1"])).unwrap()
}

#[test]
fn show_says_how_many_attempts_a_requeue_left_and_since_when() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let requeue = ["tracker", "requeue", "1", "--note", "disk cleaned"];
    let claim = ["tracker", "claim", "--holder", "lane"];
    wf(state, &["tracker", "add", "Fold"]);
    wf(state, &claim);
    wf(
        state,
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "full",
        ],
    );
    assert!(shown(state)["attempts"]["left"].is_null());

    let zero = run(state, &[&requeue[..], &["--attempts", "0"]].concat());
    assert!(!zero.status.success(), "{zero:?}");
    wf(state, &[&requeue[..], &["--attempts", "5"]].concat());
    let after = shown(state);
    let requeued = after["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(requeued["attempts"], 5);
    assert_eq!(after["attempts"]["left"], 5);
    assert_eq!(after["attempts"]["counted_since"], "requeued");
    assert_eq!(after["attempts"]["since"], requeued["at"]);

    wf(state, &claim);
    let human = wf(state, &["tracker", "show", "1"]);
    let line = "attempts left: 4 after the one under way; 1 of 5 counted since it was requeued with a number of attempts at ";
    let since = human.lines().find_map(|said| said.strip_prefix(line));
    let clock = &requeued["at"].as_str().unwrap()["2026-12-25T".len()..][.."08:00:00".len()];
    assert!(since.is_some_and(|since| since.contains(clock)), "{human}");
    assert!(human.contains("attempts given: 5. disk cleaned"), "{human}");
}
