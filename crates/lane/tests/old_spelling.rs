#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Error, Mode, Outcome, Programs};
use machines::unit::State;
use serde_json::Value;
use support::{Harness, SessionPlan, fix_and_hand_back, git};
use tracker::{Tracker, UnitId};
use uuid::Uuid;

const LEFT: &str = "left.txt";

fn workspace_head(harness: &Harness, attempt: u32) -> String {
    let text: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE attempt = ?1 AND kind = 'workspace'",
            [attempt],
            |row| row.get(0),
        )
        .unwrap();
    let result: Value = serde_json::from_str(&text).unwrap();
    result["head"].as_str().unwrap().to_owned()
}

fn store_and_checkout_from_before_the_rename(harness: &Harness) -> String {
    store::create_as_of(
        &harness.db,
        Uuid::from_u128(support::STORE_ID),
        "candidate_broken_base",
    )
    .unwrap();
    harness
        .sql()
        .execute_batch(
            "INSERT INTO task (title, body, kind, state, attempt, created_at) VALUES ('fix the greeting', 'Make the greeting say hello, world.', 'task', 'queued', 1, 0);",
        )
        .unwrap();
    let tree = harness.state_dir.join("work").join("task-1-a1");
    git(
        &harness.root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wf/task-1",
            tree.to_str().unwrap(),
            "origin/main",
        ],
    );
    std::fs::write(tree.join(LEFT), "begun before the rename").unwrap();
    git(&tree, &["add", "-A"]);
    git(&tree, &["commit", "-q", "-m", "work left by attempt 1"]);
    git(&harness.root, &["rev-parse", "wf/task-1"])
}

fn work_once(harness: &Harness) -> Result<Vec<lane::Settled>, Error> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_hand_back),
        Mode::Once,
    )
}

#[test]
fn a_lane_refuses_work_left_under_the_old_spelling_and_takes_it_up_once_renamed() {
    let harness = Harness::new();
    let left = store_and_checkout_from_before_the_rename(&harness);
    std::fs::create_dir_all(harness.state_dir.join("work/task-2-a1/.git")).unwrap();
    let refused = work_once(&harness).unwrap_err();
    let Error::WorkUnderTheOldSpelling { commands, .. } = &refused else {
        panic!("{refused:?}");
    };
    let said = refused.to_string();
    assert!(said.contains("git branch -m wf/task-1 wf/unit-1"), "{said}");
    assert!(said.contains("git worktree move "), "{said}");
    assert!(
        commands
            .lines()
            .any(|line| line.starts_with("mv ") && line.contains("task-2-a1")),
        "{commands}"
    );
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    assert_eq!(
        (unit.state, unit.attempt, unit.kind.as_str()),
        (State::Queued, 1, "unit"),
        "nothing was claimed while the old names stood"
    );
    for command in commands.lines() {
        let ran = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&harness.root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{command}: {ran:?}");
    }
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work_once(&harness).unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].attempt, 2);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    assert_eq!(workspace_head(&harness, 2), left);
    assert_eq!(
        git(&harness.root, &["show", &format!("wf/unit-1:{LEFT}")]),
        "begun before the rename"
    );
}

#[test]
fn a_lander_refuses_to_start_while_a_branch_has_the_old_name() {
    let harness = Harness::new();
    store_and_checkout_from_before_the_rename(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let refused = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("git branch -m wf/task-1 wf/unit-1"),
        "{refused}"
    );
}
