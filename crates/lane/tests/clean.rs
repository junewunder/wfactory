#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clean, Cleared, Clock, Cx, Error, InTheWay, WouldGo};
use os::Observed;
use support::{Harness, exited, git};
use tracker::{Claim, Tracker, UnitId};

const TTL_AND_A_MINUTE: SignedDuration = SignedDuration::from_mins(31);

fn cleaning<T>(harness: &Harness, what: impl FnOnce(&mut Clean<'_>) -> T) -> T {
    let mut store = harness.store();
    what(&mut Clean {
        store: &mut store,
        os: &*harness.os,
        state_dir: &harness.state_dir,
        root: &harness.root,
        git_limit: lane::DEFAULT_GIT_LIMIT,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
        cache: false,
    })
}

fn listed(harness: &Harness) -> Result<WouldGo, Error> {
    cleaning(harness, |clean| clean.would_go(harness.clock.now()))
}

fn cleared(harness: &Harness) -> Result<Cleared, Error> {
    cleaning(harness, |clean| clean.clear(harness.clock.now()))
}

fn goes(found: &WouldGo) -> Vec<PathBuf> {
    found.goes.iter().map(|left| left.path.clone()).collect()
}

fn stays(stays: &[lane::Stays]) -> Vec<PathBuf> {
    stays.iter().map(|stay| stay.path.clone()).collect()
}

fn tree_of(harness: &Harness, claim: &Claim) -> PathBuf {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, claim).workspace().unwrap().path
}

fn cut_off_with(harness: &Harness, title: &str, holder: &str, file: &str) -> PathBuf {
    Tracker::new(&mut harness.store())
        .add(title, "", "unit", harness.clock.now())
        .unwrap();
    let claim = harness.claim_next(holder);
    let tree = tree_of(harness, &claim);
    std::fs::write(tree.join(file), "half").unwrap();
    tree
}

fn in_use_by(refused: Error) -> Vec<InTheWay> {
    let said = refused.to_string();
    let Error::InUse { by } = refused else {
        panic!("{said}");
    };
    assert!(by.iter().all(|one| said.contains(&one.to_string())));
    by
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn work_an_attempt_left_uncommitted_is_on_the_branch_its_next_attempt_goes_on_from() {
    let harness = Harness::new();
    let tree = cut_off_with(&harness, "greet", "lane", "half.txt");
    let by = in_use_by(cleared(&harness).unwrap_err());
    assert!(
        matches!(&by[..], [InTheWay::Unit { unit: UnitId(1), holder, .. }] if holder == "lane"),
        "{by:?}"
    );
    harness.clock.advance(TTL_AND_A_MINUTE);

    let before = git(&harness.root, &["rev-parse", &harness.branch(1)]);
    let found = listed(&harness).unwrap();
    assert_eq!(goes(&found), std::slice::from_ref(&tree));
    assert_eq!(found.goes[0].name.as_deref(), Some("greet"));
    assert!(tree.join("half.txt").exists());
    assert_eq!(
        git(&harness.root, &["rev-parse", &harness.branch(1)]),
        before
    );
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    assert_eq!(unit.state, machines::unit::State::Claimed);

    let done = cleared(&harness).unwrap();
    assert_eq!(done.removed, std::slice::from_ref(&tree));
    assert!(!tree.exists());
    let next = harness.claim_next("lane");
    assert_eq!((next.unit.id, next.attempt), (UnitId(1), 2));
    let next_tree = tree_of(&harness, &next);
    assert_eq!(
        std::fs::read_to_string(next_tree.join("half.txt")).unwrap(),
        "half"
    );
}

#[test]
fn a_lane_that_is_alive_or_a_running_job_is_named_and_keeps_everything_until_it_ends() {
    let harness = Harness::new();
    let tree = cut_off_with(&harness, "greet", "night", "half.txt");
    harness.clock.advance(TTL_AND_A_MINUTE);
    let lane = lane::hold_name(&harness.state_dir, "night").unwrap();
    let by = in_use_by(cleared(&harness).unwrap_err());
    assert!(matches!(&by[..], [InTheWay::Unit { .. }]), "{by:?}");
    drop(lane);
    let session = lane::hold_session(&harness.state_dir, "night").unwrap();
    let by = in_use_by(cleared(&harness).unwrap_err());
    assert!(matches!(&by[..], [InTheWay::Unit { .. }]), "{by:?}");
    drop(session);

    harness.check_ends(
        "sweep",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sweep")],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        time_limit: None,
        tag: None,
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    let mut store = harness.store();
    let job = Jobs::new(&mut store, &*harness.os)
        .launch(&request, "owner", harness.clock.now())
        .unwrap();
    for refused in [
        listed(&harness).unwrap_err(),
        cleared(&harness).unwrap_err(),
    ] {
        let by = in_use_by(refused);
        assert!(
            matches!(&by[..], [InTheWay::Job { job: named, command }] if *named == job.id && command == "sweep"),
            "{by:?}"
        );
    }
    assert!(tree.join("half.txt").exists());
    harness.os.set(&job.name, exited(0));
    assert_eq!(cleared(&harness).unwrap().removed, [tree]);
}

#[test]
fn trees_that_cannot_be_committed_stay_and_are_named_and_the_others_go() {
    let harness = Harness::new();
    let unreadable = cut_off_with(&harness, "a", "one", "shut.txt");
    let cut_loose = cut_off_with(&harness, "b", "two", "half.txt");
    let fine = cut_off_with(&harness, "c", "three", "half.txt");
    let cut_to_a_locked_folder = cut_off_with(&harness, "e", "five", "half.txt");
    let locked_folder = harness.dir.path().join("not-a-record");
    std::fs::create_dir(&locked_folder).unwrap();
    std::fs::write(locked_folder.join("locked"), "").unwrap();
    std::fs::write(
        cut_to_a_locked_folder.join(".git"),
        format!("gitdir: {}", locked_folder.display()),
    )
    .unwrap();
    set_mode(&unreadable.join("shut.txt"), 0o000);
    std::fs::write(cut_loose.join(".git"), "gitdir: /moved/away").unwrap();
    harness.clock.advance(TTL_AND_A_MINUTE);

    let found = listed(&harness).unwrap();
    assert_eq!(
        stays(&found.stays),
        [cut_loose.clone(), cut_to_a_locked_folder.clone()]
    );
    let done = cleared(&harness).unwrap();
    assert_eq!(done.removed, std::slice::from_ref(&fine));
    assert_eq!(
        stays(&done.stays),
        [
            unreadable.clone(),
            cut_loose.clone(),
            cut_to_a_locked_folder.clone()
        ]
    );
    assert!(done.stays[0].why.contains("shut.txt"), "{done:?}");
    for cut in &done.stays[1..] {
        assert!(cut.why.contains("git worktree repair"), "{done:?}");
    }
    assert!(unreadable.join("shut.txt").exists() && cut_loose.join("half.txt").exists());
    assert!(cut_to_a_locked_folder.join("half.txt").exists());

    for unit in 1..=4 {
        Tracker::new(&mut harness.store())
            .park(UnitId(unit), "later", harness.clock.now())
            .unwrap();
    }
    let another = cut_off_with(&harness, "d", "four", "half.txt");
    harness.clock.advance(TTL_AND_A_MINUTE);
    harness.expire();
    let mut store = harness.store();
    let failed = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap_err();
    assert!(failed.to_string().contains("shut.txt"), "{failed}");
    assert!(!another.exists(), "one tree holds up no other");
    assert!(cut_loose.join("half.txt").exists());
    assert!(cut_to_a_locked_folder.join("half.txt").exists());
}

#[test]
fn folders_kept_between_units_go_except_those_of_a_running_lane_or_lander() {
    let harness = Harness::new();
    let state = &harness.state_dir;
    let made = [
        "kept/lane-1",
        "kept/lane-2",
        "kept/lander",
        "kept/lander.zelda",
        "keyed/lane-1",
        "keyed/session-t1.a1.e1.c0.r",
    ]
    .map(|name| state.join(name));
    let again = || {
        for path in &made {
            std::fs::create_dir_all(path.join("tree/target")).unwrap();
        }
    };
    again();
    Tracker::new(&mut harness.store())
        .add("a", "", "unit", harness.clock.now())
        .unwrap();
    let running = lane::hold_name(state, "lane-1").unwrap();
    let lander = lane::hold_lander(state, "main", Some("zelda")).unwrap();
    let done = cleared(&harness).unwrap();
    assert_eq!(
        stays(&done.stays),
        [&made[2], &made[3], &made[0], &made[4]].map(Clone::clone)
    );
    assert!(!done.removed.contains(&made[0]) && done.removed.contains(&made[1]));
    drop((running, lander));
    again();
    let done = cleared(&harness).unwrap();
    assert!(done.stays.is_empty(), "{done:?}");
    for path in made.iter().take(5) {
        assert!(!path.exists(), "{}", path.display());
        assert!(done.removed.contains(path), "{done:?}");
    }
    assert_eq!(std::fs::read_dir(state.join("kept")).unwrap().count(), 0);
}
