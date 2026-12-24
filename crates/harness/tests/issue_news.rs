#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use store::Store;
use support::{World, git};
use tracker::{Claim, HandOff, LanderTakes, NewUnit, Outside, Tracker, UnitId};
use wf::{SignedDuration, Timestamp, UnitState};

const REPO: &str = "acme/paper";
const LEASE: SignedDuration = SignedDuration::from_hours(2);
const PERSON: &str = "a-person";
const BRANCH: &str = "wf/github-acme-paper-812";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + 60 * minute).unwrap()
}

fn world() -> World {
    let world = World::new();
    let origin = format!("git@github.com:{REPO}.git");
    git(&world.repo(), &["remote", "set-url", "origin", &origin]);
    world
}

fn store(world: &World) -> Store {
    Store::open(&world.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap()
}

fn key(number: u64) -> String {
    format!("github:{REPO}#{number}")
}

fn claimed(store: &mut Store, number: u64, holder: &str, minute: i64) -> Claim {
    let issue = Outside::new(&key(number), "Fold the map", "issue");
    Tracker::new(store)
        .claim_outside(holder, LEASE, at(minute), &[issue])
        .unwrap()
        .unwrap()
}

fn queued(store: &mut Store, number: u64) -> UnitId {
    Tracker::new(store)
        .ensure_outside(
            &key(number),
            &NewUnit {
                title: "Fold the map",
                kind: "issue",
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap()
        .id()
}

fn hook(world: &World, state: &Path) -> Command {
    let mut hook = support::wfactory(&world.at(""));
    let path = std::env::var("PATH").unwrap();
    hook.args(["hook", "claude-code"])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", state)
        .env("PATH", format!("{}:{path}", world.at("bin").display()))
        .env("TZ", "UTC")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hook
}

fn answer(mut hook: Command, session: &str, prompt: &str) -> Vec<String> {
    let input = json!({
        "session_id": session,
        "cwd": "/repo",
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
    });
    let mut child = hook.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for unwanted in ["WARN", "ERROR", "error:", "zebra"] {
        assert!(!stderr.contains(unwanted), "{unwanted}: {stderr}");
    }
    if output.stdout.is_empty() {
        return Vec::new();
    }
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(reply["decision"].is_null(), "{reply}");
    let said = &reply["hookSpecificOutput"]["additionalContext"];
    said.as_str().unwrap().lines().map(str::to_owned).collect()
}

fn told(world: &World, session: &str, prompt: &str) -> Vec<String> {
    answer(hook(world, &world.at("state")), session, prompt)
}

fn logged(world: &World) -> String {
    let output = support::wfactory(&world.at(""))
        .args(["log", "--json"])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", world.at("state"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn an_issue_a_lane_holds_brings_one_line_with_its_unit_since_when_and_its_branch_once_a_session() {
    let world = world();
    let unit = claimed(&mut store(&world), 812, "lane-3", 0).unit.id;
    let expected = format!(
        "Issue #812: lane 3 has worked on it since 2027-01-15 08:00 (unit {unit}, branch {BRANCH})."
    );

    let prompt = "Have a look at #812, whose zebra is loose. Is #812 easy?";
    assert_eq!(told(&world, PERSON, prompt), [expected.as_str()]);
    assert_eq!(told(&world, PERSON, "And #812 now?"), [""; 0]);
    let link = format!("Start https://github.com/{REPO}/issues/812 please");
    assert_eq!(told(&world, "another", &link), [expected.as_str()]);

    assert!(
        !world.at("calls").exists(),
        "a prompt asks GitHub nothing, and here gh or cargo was run: {:?}",
        std::fs::read_to_string(world.at("calls"))
    );
    let log = logged(&world);
    assert!(log.contains("issue_news.told"), "{log}");
    assert!(!log.contains("zebra"), "the prompt is in the log: {log}");
}

#[test]
fn an_issue_with_no_unit_or_one_only_queued_set_aside_or_of_another_kind_brings_nothing() {
    let world = world();
    let mut store = store(&world);
    queued(&mut store, 7);
    let parked = queued(&mut store, 8);
    Tracker::new(&mut store)
        .park(parked, "not now", at(1))
        .unwrap();
    let other = Outside::new(&key(9), "Fold the map", "chore");
    Tracker::new(&mut store)
        .claim_outside("lane-1", LEASE, at(1), &[other])
        .unwrap()
        .unwrap();
    assert_eq!(
        told(&world, PERSON, "Do #7, #8, #9 and #10"),
        [""; 0],
        "none of them is news"
    );
}

#[test]
fn a_number_a_log_a_code_block_or_another_repository_holds_brings_nothing_though_a_lane_has_it() {
    let world = world();
    claimed(&mut store(&world), 812, "lane-3", 0);
    for prompt in [
        "Why?\n\n```\nfold #812\n```",
        "Why?\n2026-01-02T03:04:05Z ERROR cannot fold #812",
        "See https://github.com/acme/pens/issues/812",
        "See [#812](https://github.com/acme/pens/issues/812) or acme/pens#812",
    ] {
        assert_eq!(told(&world, PERSON, prompt), [""; 0], "{prompt:?}");
    }
    assert_eq!(told(&world, PERSON, "See #812").len(), 1);
}

#[test]
fn a_session_hears_of_an_issue_again_each_time_its_unit_changed_state() {
    let world = world();
    let mut store = store(&world);
    let first = claimed(&mut store, 812, "lane-3", 0);
    let unit = first.unit.id;
    let hears = |said: &str| {
        let line = format!("Issue #812: {said} (unit {unit}, branch {BRANCH}).");
        assert_eq!(told(&world, PERSON, "How is #812?"), [line.as_str()]);
        assert_eq!(told(&world, PERSON, "How is #812?"), [""; 0], "{said}");
    };
    hears("lane 3 has worked on it since 2027-01-15 08:00");

    Tracker::new(&mut store)
        .release(unit, first.attempt, "try again", at(1))
        .unwrap();
    assert_eq!(told(&world, PERSON, "How is #812?"), [""; 0], "queued");
    let claim = claimed(&mut store, 812, "lane-4", 2);
    hears("lane 4 has worked on it since 2027-01-15 08:02");

    let handed = HandOff {
        commit: String::from("c1"),
        base: String::from("b1"),
        checked: json!({"commit": "c1", "checks": []}),
        checks: json!([]),
        scope: None,
    };
    let (_, candidate) = Tracker::new(&mut store)
        .hand_off(unit, claim.attempt, &handed, at(5))
        .unwrap();
    hears("its change is ready and has waited to land since 2027-01-15 08:05");

    Tracker::new(&mut store)
        .take(at(6), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    hears("its change has been landing since 2027-01-15 08:06");

    Tracker::new(&mut store)
        .land(unit, candidate, "abc123", at(7))
        .unwrap();
    hears("landed at 2027-01-15 08:07");
}

#[test]
fn a_stuck_and_a_paused_unit_are_told_with_why() {
    let world = world();
    let mut store = store(&world);
    let stuck = claimed(&mut store, 7, "lane-1", 0);
    Tracker::new(&mut store)
        .escalate(stuck.unit.id, stuck.attempt, "the map\nis torn", at(1))
        .unwrap();
    let paused = claimed(&mut store, 812, "lane-3", 2);
    Tracker::new(&mut store)
        .suspend(paused.unit.id, paused.attempt, "waits on job 5", at(3))
        .unwrap();
    assert_eq!(
        told(&world, PERSON, "Compare #7 with #812"),
        [
            format!(
                "Issue #7: stuck since 2027-01-15 08:01: the map is torn (unit {}, branch wf/github-acme-paper-7).",
                stuck.unit.id
            ),
            format!(
                "Issue #812: work on it has been paused since 2027-01-15 08:03: waits on job 5 (unit {}, branch {BRANCH}).",
                paused.unit.id
            ),
        ]
    );
}

#[test]
fn a_session_is_told_of_a_unit_another_session_holds_and_never_of_its_own_or_in_a_lane() {
    let world = world();
    let mut store = store(&world);
    let unit = claimed(&mut store, 812, "claude-session-holding", 0).unit;
    assert_eq!(unit.state, UnitState::Claimed);
    let line = format!(
        "Issue #812: another session has held it since 2027-01-15 08:00 (unit {}, branch {BRANCH}).",
        unit.id
    );
    let state = world.at("state");
    assert_eq!(told(&world, "holding", "Go on with #812"), [""; 0]);
    let mut in_a_lane = hook(&world, &state);
    in_a_lane
        .env("WF_UNIT", "1")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "1");
    assert_eq!(answer(in_a_lane, PERSON, "Resolve #812"), [""; 0]);
    assert_eq!(told(&world, PERSON, "Start #812"), [line]);

    claimed(&mut store, 7, "t3-thread-holding", 1);
    let mut in_its_thread = hook(&world, &state);
    in_its_thread.env("T3CODE_THREAD_ID", "holding");
    assert_eq!(answer(in_its_thread, PERSON, "Go on with #7"), [""; 0]);
}

#[test]
fn a_prompt_that_names_no_issue_opens_no_state() {
    let world = world();
    let state = world.at("unopened");
    let quiet = answer(hook(&world, &state), PERSON, "Run `fold #812`");
    assert_eq!(quiet, [""; 0]);
    assert!(!state.exists());
    assert_eq!(answer(hook(&world, &state), PERSON, "Do #812"), [""; 0]);
}
