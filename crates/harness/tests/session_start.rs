#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use support::git;

const TRIES_ON_A_BUSY_MACHINE: usize = 20;

fn answer(world: &Path, input: &Value) -> String {
    answer_of(support::wfactory(world), world, input)
}

fn answer_of(mut wfactory: Command, world: &Path, input: &Value) -> String {
    let mut child = wfactory
        .args(["hook", "claude-code"])
        .current_dir(world.join("repo"))
        .env("WF_STATE_DIR", world.join("state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn told_at_the_start(world: &Path, source: &str) -> String {
    let input = json!({
        "session_id": "s1",
        "cwd": world.join("repo"),
        "hook_event_name": "SessionStart",
        "source": source,
    });
    let answer: Value = serde_json::from_str(&answer(world, &input)).unwrap();
    answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_new_a_resumed_and_a_compacted_session_are_each_told_where_the_checkout_stands() {
    let world = tempfile::tempdir().unwrap();
    let world = world.path();
    let repo = world.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "Say hello"]);

    let before_a_call = json!({
        "session_id": "s1",
        "cwd": repo,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "true"},
    });
    let mut in_a_lane = support::wfactory(world);
    in_a_lane.envs([("WF_UNIT", "7"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "9")]);
    assert_eq!(answer_of(in_a_lane, world, &before_a_call), "");
    assert!(
        !world.join("state").exists(),
        "in a lane's session a moment nothing answers opens no state"
    );
    assert_eq!(answer(world, &before_a_call), "");

    for (source, file) in [("startup", "one"), ("resume", "two"), ("compact", "three")] {
        std::fs::write(repo.join(file), "").unwrap();
        let mut told = String::new();
        for _ in 0..TRIES_ON_A_BUSY_MACHINE {
            told = told_at_the_start(world, source);
            if !told.contains("(slow)") {
                break;
            }
        }
        assert!(told.starts_with("Branch main at "), "{source}: {told}");
        assert!(told.contains("No remote origin."), "{source}: {told}");
        assert!(told.contains(file), "{source}: {told}");
    }
}

#[test]
fn a_session_on_a_units_branch_is_told_whose_it_is_and_the_units_own_session_that_it_works_on_it() {
    let world = tempfile::tempdir().unwrap();
    let world = world.path();
    let repo = world.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "Say hello"]);
    git(&repo, &["checkout", "-q", "-b", "wf/github-acme-paper-812"]);
    std::fs::create_dir(world.join("state")).unwrap();
    let mut store =
        store::Store::open(&world.join("state/state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let issue = tracker::Outside::new("github:acme/paper#812", "Fold the map", "issue");
    let unit = tracker::Tracker::new(&mut store)
        .claim_outside(
            "lane-3",
            wf::SignedDuration::from_hours(2),
            wf::Timestamp::from_second(1_800_000_000).unwrap(),
            &[issue],
        )
        .unwrap()
        .unwrap()
        .unit
        .id;
    drop(store);

    let told = |in_a_lane: bool| {
        let input = json!({
            "session_id": "s1",
            "cwd": repo,
            "hook_event_name": "SessionStart",
            "source": "startup",
        });
        let mut told = String::new();
        for _ in 0..TRIES_ON_A_BUSY_MACHINE {
            let mut wfactory = support::wfactory(world);
            if in_a_lane {
                let unit = unit.to_string();
                wfactory.envs([
                    ("WF_UNIT", unit.as_str()),
                    ("WF_ATTEMPT", "1"),
                    ("WF_EFFECT", "9"),
                ]);
            }
            told = answer_of(wfactory, world, &input);
            if !told.contains("(slow)") {
                break;
            }
        }
        let answer: Value = serde_json::from_str(&told).unwrap();
        let text = &answer["hookSpecificOutput"]["additionalContext"];
        text.as_str().unwrap().to_owned()
    };
    let belongs = format!("This branch belongs to issue #812 \"Fold the map\" (unit {unit}): ");
    let to_a_person = told(false);
    assert!(
        to_a_person.contains(&format!("{belongs}lane 3 has worked on it since ")),
        "{to_a_person}"
    );
    let to_its_lane = told(true);
    assert!(
        to_its_lane.contains(&format!("{belongs}this session works on it.")),
        "{to_its_lane}"
    );
}
