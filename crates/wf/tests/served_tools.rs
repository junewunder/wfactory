#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use serde_json::{Value, json};
use test_services::command_in_world;

fn lane(effect: i64, tool: &str, took_ms: Option<i64>, why: Option<&str>) {
    tracing::info!(
        name: "tool.called",
        unit = 1, attempt = 1, effect, tool, refused = why.is_some(), took_ms, why, "tool.called"
    );
}

fn opened(owner_session: &str, tool: &str, took_ms: Option<i64>, why: Option<&str>) {
    tracing::info!(
        name: "tool.called",
        owner_session, tool, refused = why.is_some(), took_ms, why, "tool.called"
    );
}

fn fixture(calls: impl FnOnce()) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    let (layer, guard) = logdb::open(
        &state.path().join("log.db"),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, calls);
    drop(guard);
    state
}

fn said(state: &Path, args: &[&str]) -> String {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state)
        .args(["report", "served-tools"])
        .args(args)
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn tools(state: &Path, args: &[&str]) -> Vec<Value> {
    let report: Value = serde_json::from_str(&said(state, &[args, &["--json"]].concat())).unwrap();
    report["tools"].as_array().unwrap().clone()
}

#[test]
fn refusals_that_differ_only_in_an_id_or_a_path_are_one_reason_from_every_kind_of_session() {
    let state = fixture(|| {
        lane(1, "lookup", Some(10), None);
        lane(1, "lookup", Some(30), None);
        lane(
            1,
            "start_job",
            Some(5),
            Some("job 12 in /w/one is still running"),
        );
        lane(
            2,
            "start_job",
            Some(7),
            Some("job 4096 in /w/two/b.rs is still running"),
        );
        opened(
            "a",
            "start_job",
            Some(900),
            Some("job 7 in src/c is still running"),
        );
        opened("a", "start_job", Some(6), Some("no room"));
        opened("b", "start_job", Some(8), None);
    });
    let tools = tools(state.path(), &[]);
    assert_eq!(
        tools[0],
        json!({
            "tool": "start_job", "waits_by_design": true,
            "calls": 5, "sessions": 4, "refused": 4,
            "refusals": [
                {"why": "job <n> in <path> is still running", "calls": 3},
                {"why": "no room", "calls": 1},
            ],
            "reasons_not_shown": 0,
            "timed": 5, "median_ms": 7, "longest_ms": 900, "answers_cut": 0,
        })
    );
    assert_eq!(tools[1]["tool"], "lookup", "most refusals come first");
    assert_eq!(tools[1]["sessions"], 1);
}

#[test]
fn a_call_logged_before_times_and_reasons_were_is_counted_with_both_unknown() {
    let state = fixture(|| {
        tracing::info!(name: "tool.called", unit = 1, attempt = 1, effect = 1, tool = "take", refused = true, bytes = 9, "tool.called");
        tracing::info!(name: "tool.called", unit = 1, attempt = 1, effect = 1, tool = "lookup", refused = false, bytes = 9, left_out_bytes = 4, "tool.called");
        lane(2, "take", Some(40), Some("no unit 3"));
    });
    let tools = tools(state.path(), &[]);
    assert_eq!(tools[0]["calls"], 2);
    assert_eq!(tools[0]["refused"], 2);
    assert_eq!(
        tools[0]["refusals"],
        json!([{"why": "no unit <n>", "calls": 1}, {"why": null, "calls": 1}])
    );
    assert_eq!(
        (&tools[0]["timed"], &tools[0]["median_ms"]),
        (&json!(1), &json!(40))
    );
    assert_eq!(tools[1]["median_ms"], Value::Null);
    assert_eq!(tools[1]["longest_ms"], Value::Null);
    assert_eq!(tools[1]["answers_cut"], 1);
    let text = said(state.path(), &[]);
    let old = text.lines().rfind(|line| line.starts_with("lookup"));
    assert_eq!(
        old.unwrap().split_whitespace().collect::<Vec<_>>(),
        ["lookup", "unknown", "unknown", "0", "of", "1", "no"],
        "{text}"
    );
}

#[test]
fn a_tool_that_waits_by_design_is_marked_and_does_not_lead_the_slow_ones() {
    let state = fixture(|| {
        lane(1, "job", Some(540_000), None);
        lane(1, "lookup", Some(20), None);
        lane(1, "compare", Some(4_200), None);
    });
    let text = said(state.path(), &[]);
    let (_, slowest) = text.split_once("slowest first\n").unwrap();
    assert_eq!(
        slowest.trim_end(),
        "\
TOOL     MEDIAN   LONGEST  TIMED   WAITS
compare  4.2 s    4.2 s    1 of 1  no
lookup   20 ms    20 ms    1 of 1  no
job      9.0 min  9.0 min  1 of 1  by design"
    );
}

#[test]
fn a_list_of_reasons_is_cut_at_top_and_an_empty_log_says_so() {
    let state = fixture(|| {
        for why in ["no room", "no room", "no such job", "held"] {
            lane(1, "start_job", Some(1), Some(why));
        }
    });
    let shown = tools(state.path(), &["--top", "1"]);
    assert_eq!(
        shown[0]["refusals"],
        json!([{"why": "no room", "calls": 2}])
    );
    assert_eq!(shown[0]["reasons_not_shown"], 2);
    let text = said(state.path(), &["--top", "1"]);
    assert!(text.contains("and 2 more reasons: see --top"), "{text}");
    let empty = fixture(|| {});
    assert_eq!(
        said(empty.path(), &[]).trim_end(),
        "no session called a tool the factory serves"
    );
}
