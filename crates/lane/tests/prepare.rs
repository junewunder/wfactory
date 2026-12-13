#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::Mutex;

use lane::{Clock, Mode, PrepareTree, Programs, Settings, Settle};
use support::{GREETING, Harness, SessionPlan, exited, fix_and_hand_off, remote_file};
use tracker::Tracker;

static PREPARED: Mutex<Vec<(PathBuf, PathBuf, PathBuf, bool)>> = Mutex::new(Vec::new());

fn note_the_tree(tree: &PrepareTree<'_>) -> Result<(), String> {
    PREPARED.lock().unwrap().push((
        tree.checkout.to_path_buf(),
        tree.tree.to_path_buf(),
        tree.kept.to_path_buf(),
        tree.tree.join(".git").exists() && tree.kept.is_dir(),
    ));
    Ok(())
}

fn refuse_the_tree(_: &PrepareTree<'_>) -> Result<(), String> {
    Err(String::from("the private folder to link in is missing"))
}

fn add(harness: &Harness) {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
}

#[test]
fn the_factorys_prepare_runs_in_every_lane_and_landing_work_tree_with_a_folder_kept_per_holder() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(note_the_tree);
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    setup.settings = Settings {
        holder: String::from(lane::LANDER_HOLDER),
        ..setup.settings
    };
    let landed = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::UntilEmpty,
    )
    .unwrap();
    assert_eq!(landed[0].outcome_name(), "landed");
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    let id = tracker::UnitId(1);
    assert_eq!(
        *PREPARED.lock().unwrap(),
        [
            (
                harness.root.clone(),
                lane::work_tree(&harness.state_dir, id, 1),
                lane::kept_dir(&harness.state_dir, "lane"),
                true
            ),
            (
                harness.root.clone(),
                lane::landing_tree(&harness.state_dir, id, 1),
                lane::kept_dir(&harness.state_dir, lane::LANDER_HOLDER),
                true
            ),
        ]
    );
}

#[test]
fn a_work_tree_the_factory_cannot_prepare_escalates_the_unit_without_a_session() {
    let harness = Harness::new();
    add(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(refuse_the_tree);
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "prepare_failed", "{settled:?}");
    let Settle::Escalate { reason } = &settled[0].settle else {
        panic!("{settled:?}");
    };
    assert!(
        reason.contains("the private folder to link in is missing"),
        "{reason}"
    );
    assert!(support::starts_of(&harness, "claude").is_empty());
}
