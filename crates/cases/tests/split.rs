#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use cases::{CASES_DIR, Split, assigned_split, refuse_goals_on_both_sides};

const PARENT: &str = "github:owner/repo#1";

fn holds(root: &Path, id: &str, unit: &str, goal: &str, split: Split) {
    let revision = "1".repeat(40);
    let text = format!(
        "title = \"Made-up {id}\"\nunit = \"{unit}\"\ngoal = \"{goal}\"\nattempt = 1\nbase = \"{revision}\"\nlanded = \"{revision}\"\nsplit = \"{}\"\n",
        split.name()
    );
    std::fs::create_dir_all(root.join(CASES_DIR)).unwrap();
    std::fs::write(root.join(CASES_DIR).join(format!("{id}.toml")), text).unwrap();
}

#[test]
fn no_goal_of_the_tracked_cases_is_on_both_sides() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(root.join("Cargo.lock").is_file(), "{}", root.display());
    if let Err(error) = refuse_goals_on_both_sides(&root) {
        panic!("{error:#}");
    }
}

#[test]
fn two_children_of_one_parent_on_both_sides_are_refused_and_both_named() {
    for goal_of_the_second in [PARENT, "github:Owner/Repo#1"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        holds(
            root,
            "first",
            "github:owner/repo#2",
            PARENT,
            Split::Development,
        );
        holds(
            root,
            "second",
            "github:owner/repo#3",
            goal_of_the_second,
            Split::HeldOut,
        );
        holds(
            root,
            "alone",
            "github:owner/repo#4",
            "github:owner/repo#4",
            Split::HeldOut,
        );
        let said = refuse_goals_on_both_sides(root).unwrap_err().to_string();
        assert!(
            said.contains("Made-up first (first)") && said.contains("Made-up second (second)"),
            "{said}"
        );
        assert!(!said.contains("alone"), "{said}");
        holds(
            root,
            "second",
            "github:owner/repo#3",
            goal_of_the_second,
            Split::Development,
        );
        refuse_goals_on_both_sides(root).unwrap();
    }
}

#[test]
fn a_parent_and_its_child_are_one_goal() {
    let dir = tempfile::tempdir().unwrap();
    holds(dir.path(), "parent", PARENT, PARENT, Split::HeldOut);
    holds(
        dir.path(),
        "child",
        "github:owner/repo#2",
        PARENT,
        Split::Development,
    );
    let said = refuse_goals_on_both_sides(dir.path())
        .unwrap_err()
        .to_string();
    assert!(
        said.contains("(parent)") && said.contains("(child)"),
        "{said}"
    );
}

#[test]
fn a_manifest_with_no_goal_fails_the_check() {
    let dir = tempfile::tempdir().unwrap();
    holds(dir.path(), "aimless", PARENT, "", Split::Development);
    let said = refuse_goals_on_both_sides(dir.path())
        .unwrap_err()
        .to_string();
    assert!(said.contains("Made-up aimless (aimless)"), "{said}");
}

#[test]
fn a_goal_is_assigned_the_same_split_everywhere() {
    for (goal, split) in [
        ("github:owner/repo#1", Split::Development),
        ("github:owner/repo#2", Split::Development),
        ("github:owner/repo#10", Split::HeldOut),
        ("github:Owner/Repo#10", Split::HeldOut),
    ] {
        assert_eq!(assigned_split(goal), split, "{goal}");
    }
}

#[test]
fn one_goal_in_three_is_held_out() {
    let held_out = (1..=3000)
        .filter(|number| assigned_split(&format!("github:owner/repo#{number}")) == Split::HeldOut)
        .count();
    assert_eq!(held_out, 992);
}
