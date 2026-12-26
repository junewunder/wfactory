#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clock, Cx, LanderOf, Mode, Programs, Setup, candidate_ref};
use os::{JobName, Observed};
use support::{Capture, Harness, captured, git, ref_of};
use tracker::{Ensured, NewUnit, Tracker, UnitId};

const LOOKS: usize = 100;
const BETWEEN_LOOKS: SignedDuration = SignedDuration::from_secs(5);

fn lander_looks(harness: &Harness, setup: &mut Setup<'_>) {
    harness.clock.advance(BETWEEN_LOOKS);
    let settled =
        lane::land_queue(setup, lane::serial, &LanderOf::Branch, Mode::Once).expect("a look");
    assert!(settled.is_empty(), "{settled:?}");
}

fn lane_looks(harness: &Harness, setup: &mut Setup<'_>) {
    harness.clock.advance(BETWEEN_LOOKS);
    let settled = lane::work(setup, &Programs::new(), Mode::Once).expect("a look");
    assert!(settled.is_empty(), "{settled:?}");
}

fn git_commands(capture: &Capture) -> Vec<String> {
    capture
        .named("git.run")
        .into_iter()
        .map(|ran| ran["args"].clone())
        .collect()
}

fn branch_ref(harness: &Harness, unit: UnitId) -> String {
    format!("refs/heads/{}", harness.branch(unit.0))
}

fn claimed_with_a_tree(harness: &Harness, title: &str) -> tracker::Claim {
    let claim = harness.claim(title);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, &claim).workspace().unwrap();
    claim
}

fn finish(harness: &Harness, claim: &tracker::Claim) {
    Tracker::new(&mut harness.store())
        .finish(claim.unit.id, claim.attempt, "", harness.clock.now())
        .unwrap();
}

fn release_and_drop(harness: &Harness, claim: &tracker::Claim) {
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let now = harness.clock.now();
    tracker
        .release(claim.unit.id, claim.attempt, "", now)
        .unwrap();
    tracker.drop_unit(claim.unit.id, "", now).unwrap();
}

fn parked_with_refs(harness: &Harness) -> UnitId {
    let claim = harness.claim("parked");
    let parked = claim.unit.id;
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let now = harness.clock.now();
    tracker.release(parked, claim.attempt, "", now).unwrap();
    tracker.park(parked, "", now).unwrap();
    for name in [candidate_ref(parked, 1), branch_ref(harness, parked)] {
        git(&harness.root, &["update-ref", &name, "HEAD"]);
    }
    parked
}

fn dropped_with_its_branch_checked_out(harness: &Harness) -> UnitId {
    let claim = harness.claim("dropped");
    release_and_drop(harness, &claim);
    git(
        &harness.root,
        &["switch", "-q", "-c", &harness.branch(claim.unit.id.0)],
    );
    claim.unit.id
}

fn sleeper(harness: &Harness, store: &mut store::Store, tag: &str, dir: &Path) -> JobName {
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sleeper")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: Some(tag.to_owned()),
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    let mut jobs = Jobs::new(store, &*harness.os);
    jobs.launch(&request, "lane", harness.clock.now()).unwrap();
    jobs.list(None).unwrap()[0].name.clone()
}

#[test]
fn a_lander_or_lane_that_finds_nothing_starts_no_git_after_its_first_look() {
    for looks in [lander_looks, lane_looks] {
        let harness = Harness::new();
        let parked = parked_with_refs(&harness);
        let checked_out = dropped_with_its_branch_checked_out(&harness);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let ((), first) = captured(|| looks(&harness, &mut setup));
        let tidying = git_commands(&first)
            .into_iter()
            .filter(|args| args.contains(lane::CANDIDATE_REFS) || args.starts_with("worktree"))
            .count();
        assert_eq!(tidying, 2, "{:?}", git_commands(&first));
        let ((), rest) = captured(|| {
            for _ in 1..LOOKS {
                looks(&harness, &mut setup);
            }
        });
        assert_eq!(git_commands(&rest), Vec::<String>::new());
        for kept in [parked, checked_out] {
            assert!(ref_of(&harness, &branch_ref(&harness, kept)).is_some());
        }
    }
}

#[test]
fn a_unit_done_or_dropped_between_looks_loses_its_refs_and_its_tree_at_the_next_look() {
    let harness = Harness::new();
    let done = claimed_with_a_tree(&harness, "done");
    let dropped = claimed_with_a_tree(&harness, "dropped");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lander_looks(&harness, &mut setup);
    for (claim, ends) in [
        (&done, finish as fn(&Harness, &tracker::Claim)),
        (&dropped, release_and_drop),
    ] {
        let unit = claim.unit.id;
        let tree = lane::work_tree(&harness.state_dir, unit, claim.attempt);
        lander_looks(&harness, &mut setup);
        assert!(tree.exists());
        assert!(ref_of(&harness, &branch_ref(&harness, unit)).is_some());
        ends(&harness, claim);
        lander_looks(&harness, &mut setup);
        assert!(!tree.exists());
        assert_eq!(ref_of(&harness, &branch_ref(&harness, unit)), None);
    }
}

#[test]
fn a_finished_units_branch_someone_had_checked_out_goes_at_the_look_after_they_leave_it() {
    let harness = Harness::new();
    let unit = dropped_with_its_branch_checked_out(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lander_looks(&harness, &mut setup);
    assert!(ref_of(&harness, &branch_ref(&harness, unit)).is_some());
    git(&harness.root, &["switch", "-q", "main"]);
    lander_looks(&harness, &mut setup);
    assert_eq!(ref_of(&harness, &branch_ref(&harness, unit)), None);
}

#[test]
fn the_ref_of_a_revert_goes_at_the_look_after_the_unit_that_took_it_is_dropped() {
    let harness = Harness::new();
    let undone = harness.claim("undone");
    finish(&harness, &undone);
    let revert = lane::undo_ref(undone.unit.id);
    git(&harness.root, &["update-ref", &revert, "HEAD"]);
    let takes_it = NewUnit {
        title: "takes the revert",
        kind: "code",
        ..NewUnit::default()
    };
    let Ensured::Added(undo) = Tracker::new(&mut harness.store())
        .add_undo(undone.unit.id, &takes_it, harness.clock.now())
        .unwrap()
    else {
        panic!("nothing undid it yet");
    };
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lander_looks(&harness, &mut setup);
    let ((), second) = captured(|| lander_looks(&harness, &mut setup));
    assert_eq!(git_commands(&second), Vec::<String>::new());
    assert!(ref_of(&harness, &revert).is_some());
    Tracker::new(&mut harness.store())
        .drop_unit(undo, "", harness.clock.now())
        .unwrap();
    lander_looks(&harness, &mut setup);
    assert_eq!(ref_of(&harness, &revert), None);
}

#[test]
fn a_finished_units_unlanded_branch_goes_at_the_look_after_the_remote_has_its_work() {
    let harness = Harness::new();
    let claim = harness.claim("done by hand");
    let name = branch_ref(&harness, claim.unit.id);
    let tree = git(&harness.root, &["rev-parse", "HEAD^{tree}"]);
    let commit = git(
        &harness.root,
        &["commit-tree", "-p", "HEAD", "-m", "by hand", &tree],
    );
    git(&harness.root, &["update-ref", &name, &commit]);
    finish(&harness, &claim);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lander_looks(&harness, &mut setup);
    let ((), capture) = captured(|| lander_looks(&harness, &mut setup));
    assert_eq!(git_commands(&capture), Vec::<String>::new());
    assert_eq!(ref_of(&harness, &name), Some(commit.clone()));
    git(
        &harness.root,
        &["push", "-q", "origin", &format!("{commit}:refs/heads/main")],
    );
    lander_looks(&harness, &mut setup);
    assert_eq!(ref_of(&harness, &name), None);
}

#[test]
fn the_first_look_after_a_start_deletes_what_was_left_while_nothing_ran() {
    let harness = Harness::new();
    let claim = harness.claim("done");
    finish(&harness, &claim);
    let left = candidate_ref(claim.unit.id, 1);
    for _ in 0..2 {
        git(&harness.root, &["update-ref", &left, "HEAD"]);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        lander_looks(&harness, &mut setup);
        assert_eq!(ref_of(&harness, &left), None);
    }
}

#[test]
fn a_dropped_units_tree_still_in_use_goes_with_its_branch_once_its_job_ends() {
    let harness = Harness::new();
    harness.os.on_stop(|_| None);
    let claim = claimed_with_a_tree(&harness, "dropped");
    let unit = claim.unit.id;
    let tree = lane::work_tree(&harness.state_dir, unit, 1);
    let mut store = harness.store();
    let job = sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    release_and_drop(&harness, &claim);
    let mut setup = harness.setup(&mut store, &harness.worker);
    for _ in 0..3 {
        lander_looks(&harness, &mut setup);
        assert!(tree.exists());
    }
    harness.os.set(&job, Observed::Absent);
    lander_looks(&harness, &mut setup);
    assert!(!tree.exists());
    assert_eq!(ref_of(&harness, &branch_ref(&harness, unit)), None);
}

#[test]
fn a_branch_a_session_started_after_its_unit_was_dropped_is_not_tidied_away() {
    for (by, is_kept) in [("\nWf-Started-By: someone", true), ("", false)] {
        let harness = Harness::new();
        let claim = harness.claim("dropped");
        release_and_drop(&harness, &claim);
        let branch = harness.branch(claim.unit.id.0);
        let message = format!("Start it\n\nWf-Claim: a-key{by}");
        for args in [
            &["switch", "-q", "-c", &branch][..],
            &["commit", "-q", "--allow-empty", "-m", &message],
            &["commit", "-q", "--allow-empty", "-m", "work not pushed"],
            &["switch", "-q", "main"],
        ] {
            git(&harness.root, args);
        }
        let mut store = harness.store();
        lane_looks(&harness, &mut harness.setup(&mut store, &harness.worker));
        let left = git(&harness.root, &["branch", "--list", &branch]);
        assert_eq!(!left.is_empty(), is_kept, "{left}");
    }
}
