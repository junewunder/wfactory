#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::{Cx, Error, Outcome, Stop, Workspace};
use machines::unit::State;
use support::{
    Capture, GREETING, Harness, SessionPlan, captured, fix_and_check, git, killed_after,
    push_elsewhere, remote_file,
};
use tracker::Claim;

const WRITTEN_FIRST: &str = "a-first.txt";
const NEVER_WRITTEN: &str = "z-last.slow";
const KILLS_THE_GIT_THAT_ADDS_THE_TREE: &str = r#"#!/bin/sh
if [ -e "$0.killed" ]; then exec cat; fi
above=$PPID
adding=
while [ "$above" -gt 1 ]; do
    adding="$adding $above"
    case "$(ps -ww -o args= -p "$above")" in
    *"worktree add"*)
        touch "$0.killed"
        kill -9 $adding
        exit 1 ;;
    esac
    above=$(ps -o ppid= -p "$above" | tr -d ' ')
done
exec cat
"#;

fn git_dies_halfway_through_the_next_tree(harness: &Harness) {
    push_elsewhere(&harness.origin, WRITTEN_FIRST, "first");
    push_elsewhere(&harness.origin, NEVER_WRITTEN, "last");
    let filter = harness.dir.path().join("kills-git");
    os::write_program(&filter, KILLS_THE_GIT_THAT_ADDS_THE_TREE).unwrap();
    git(
        &harness.root,
        &["config", "filter.slow.smudge", filter.to_str().unwrap()],
    );
    std::fs::write(
        harness.root.join(".git/info/attributes"),
        "*.slow filter=slow\n",
    )
    .unwrap();
}

fn made<'a>(
    harness: &Harness,
    claim: &Claim,
    make: impl FnOnce(&mut Cx<'_>) -> Result<Workspace, Stop> + 'a,
) -> Result<Workspace, Stop> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    make(&mut Cx::new(&mut setup, claim))
}

fn killed_halfway(
    harness: &Harness,
    claim: &Claim,
    make: impl FnOnce(&mut Cx<'_>) -> Result<Workspace, Stop>,
) -> PathBuf {
    git_dies_halfway_through_the_next_tree(harness);
    assert!(
        killed_after(
            |command| command.starts_with("worktree add"),
            || drop(made(harness, claim, make)),
        ),
        "the lane was meant to die with the git that adds its tree"
    );
    let tree = harness.state_dir.join("work/unit-1-a1");
    assert!(tree.join(WRITTEN_FIRST).exists());
    assert!(!tree.join(NEVER_WRITTEN).exists());
    let record = harness.root.join(".git/worktrees/unit-1-a1");
    assert_eq!(
        std::fs::read_to_string(record.join("locked"))
            .unwrap()
            .trim_end(),
        "initializing"
    );
    tree
}

fn assert_whole(tree: &Path) {
    assert_eq!(git(tree, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(tree.join(NEVER_WRITTEN)).unwrap(),
        "last"
    );
}

fn assert_removed_once(capture: &Capture) {
    let removed = capture.named("workspace.half_made_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(removed[0]["path"].ends_with("unit-1-a1"), "{removed:?}");
}

#[test]
fn a_lane_killed_while_git_adds_its_work_tree_makes_it_again_and_goes_on_with_its_attempt() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let tree = killed_halfway(&harness, &claim, |cx| cx.workspace());
    let branch = harness.branch(1);
    assert_eq!(git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);

    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            |cx, unit| {
                assert_whole(&cx.workspace()?.path);
                fix_and_check(cx, unit)
            },
            &claim,
        )
    });
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_removed_once(&capture);
    let unit = harness.unit(&claim);
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    for (file, landed) in [
        (GREETING, "hello, world"),
        (WRITTEN_FIRST, "first"),
        (NEVER_WRITTEN, "last"),
    ] {
        assert_eq!(remote_file(&harness, file), landed);
    }
}

fn whole_with_work_in_it(harness: &Harness, claim: &Claim) -> PathBuf {
    assert!(killed_after(
        |command| command.starts_with("worktree add"),
        || drop(made(harness, claim, |cx| cx.workspace())),
    ));
    let tree = harness.state_dir.join("work/unit-1-a1");
    std::fs::write(tree.join("half.txt"), "half").unwrap();
    std::fs::remove_file(tree.join(GREETING)).unwrap();
    tree
}

fn lock_as_git_does_while_it_adds(harness: &Harness, tree: &Path) {
    let tree = tree.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "lock", "--reason", "initializing", tree],
    );
}

#[test]
fn a_whole_work_tree_with_uncommitted_work_is_kept_as_it_is_by_a_step_that_resumes() {
    for is_locked in [false, true] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        let tree = whole_with_work_in_it(&harness, &claim);
        if is_locked {
            lock_as_git_does_while_it_adds(&harness, &tree);
        }
        let (workspace, capture) = captured(|| made(&harness, &claim, |cx| cx.workspace()));
        assert_eq!(workspace.unwrap().path, tree);
        assert_eq!(
            std::fs::read_to_string(tree.join("half.txt")).unwrap(),
            "half"
        );
        assert!(!tree.join(GREETING).exists());
        assert!(capture.named("workspace.half_made_removed").is_empty());
    }
}

#[test]
fn the_next_attempt_takes_the_work_from_a_whole_tree_git_was_killed_before_unlocking() {
    let harness = Harness::new();
    let lapsed = harness.claim("fix the greeting");
    let left = whole_with_work_in_it(&harness, &lapsed);
    lock_as_git_does_while_it_adds(&harness, &left);
    harness.clock.advance(SignedDuration::from_mins(31));
    let next = harness.claim_next("new");
    let workspace = made(&harness, &next, |cx| cx.workspace()).unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.path.join("half.txt")).unwrap(),
        "half"
    );
    assert!(!workspace.path.join(GREETING).exists());
    assert!(!left.exists());
}

#[test]
fn a_whole_tree_at_the_tip_that_git_was_killed_before_unlocking_is_made_again() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    assert!(killed_after(
        |command| command.starts_with("worktree add"),
        || drop(made(&harness, &claim, |cx| cx.workspace_at_tip())),
    ));
    let tree = harness.state_dir.join("work/unit-1-a1");
    lock_as_git_does_while_it_adds(&harness, &tree);
    let workspace = made(&harness, &claim, |cx| cx.workspace_at_tip()).unwrap();
    assert_eq!(workspace.path, tree);
    assert_eq!(git(&tree, &["status", "--porcelain"]), "");
}

#[test]
fn a_half_made_tree_whose_record_cannot_be_read_is_handed_to_no_session() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let tree = killed_halfway(&harness, &claim, |cx| cx.workspace());
    let names_the_tree = harness.root.join(".git/worktrees/unit-1-a1/gitdir");
    let set_mode = |mode| {
        std::fs::set_permissions(&names_the_tree, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    set_mode(0o000);
    let refused = made(&harness, &claim, |cx| cx.workspace());
    assert!(
        matches!(&refused, Err(Stop::Broken(Error::Io { path, .. })) if path.ends_with("unit-1-a1/gitdir")),
        "{refused:?}"
    );
    set_mode(0o644);
    let named = std::fs::read(&names_the_tree).unwrap();
    std::fs::remove_file(&names_the_tree).unwrap();
    let refused = made(&harness, &claim, |cx| cx.workspace());
    assert!(
        matches!(&refused, Err(Stop::Broken(Error::WorkOutOfReach { path })) if *path == tree),
        "{refused:?}"
    );
    assert!(tree.join(WRITTEN_FIRST).exists());

    std::fs::write(&names_the_tree, named).unwrap();
    assert_whole(&made(&harness, &claim, |cx| cx.workspace()).unwrap().path);
}

#[test]
fn a_work_tree_at_the_tip_that_git_was_killed_adding_is_made_again() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    killed_halfway(&harness, &claim, |cx| cx.workspace_at_tip());
    let (workspace, capture) = captured(|| made(&harness, &claim, |cx| cx.workspace_at_tip()));
    assert_whole(&workspace.unwrap().path);
    assert_removed_once(&capture);
}

#[test]
fn the_next_attempt_takes_no_file_a_killed_git_never_wrote_for_one_the_last_attempt_deleted() {
    let harness = Harness::new();
    let lapsed = harness.claim("fix the greeting");
    let half_made = killed_halfway(&harness, &lapsed, |cx| cx.workspace());
    harness.clock.advance(SignedDuration::from_mins(31));
    let next = harness.claim_next("new");
    let (workspace, capture) = captured(|| made(&harness, &next, |cx| cx.workspace()));
    let workspace = workspace.unwrap();
    assert_whole(&workspace.path);
    assert_eq!(workspace.head, workspace.base);
    assert!(!half_made.exists());
    assert_removed_once(&capture);
}

#[test]
fn tidy_removes_a_half_made_tree_of_a_lapsed_attempt_and_commits_nothing_from_it() {
    let harness = Harness::new();
    let lapsed = harness.claim("fix the greeting");
    let half_made = killed_halfway(&harness, &lapsed, |cx| cx.workspace());
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let mut store = harness.store();
    let (tidied, capture) =
        captured(|| lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap());
    assert_eq!(tidied.removed, vec![half_made.clone()]);
    assert!(!half_made.exists());
    assert_removed_once(&capture);
    assert_eq!(
        git(&harness.root, &["rev-parse", &harness.branch(1)]),
        git(&harness.root, &["rev-parse", "origin/main"])
    );
}

#[test]
fn a_tree_git_had_only_registered_when_it_was_killed_is_made_again() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let tree = killed_halfway(&harness, &claim, |cx| cx.workspace());
    std::fs::remove_dir_all(&tree).unwrap();
    std::fs::remove_file(harness.root.join(".git/worktrees/unit-1-a1/HEAD")).unwrap();
    let (workspace, capture) = captured(|| made(&harness, &claim, |cx| cx.workspace()));
    assert_whole(&workspace.unwrap().path);
    assert_removed_once(&capture);
}
