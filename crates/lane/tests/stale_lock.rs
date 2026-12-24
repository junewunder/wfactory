#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::SignedDuration;
use lane::{
    Clock, Cx, DEFAULT_GIT_LIMIT, LEFT_WORK_NOT_COMMITTED, Outcome, ReviewAsk, Reviewed, Said,
    Settle, Stop, Submitted, Workspace,
};
use machines::unit::State;
use os::Observed;
use support::{
    Answer, Capture, GREETING, Harness, SessionPlan, ask, captured, exited, fix_and_land, git,
    push_elsewhere, remote_file, remote_head, starts_of,
};
use tracker::{Claim, Tracker, Unit};

fn index_lock_of_the_first_attempt(harness: &Harness) -> PathBuf {
    harness.root.join(".git/worktrees/unit-1-a1/index.lock")
}

fn lock_of_the_remote_branch(harness: &Harness) -> PathBuf {
    harness.root.join(".git/refs/remotes/origin/main.lock")
}

fn plant_older_than_the_limit(lock: &Path) {
    std::fs::write(lock, "").unwrap();
    let file = std::fs::File::options().write(true).open(lock).unwrap();
    let written = file.metadata().unwrap().modified().unwrap();
    file.set_modified(written - DEFAULT_GIT_LIMIT - Duration::from_secs(1))
        .unwrap();
}

fn session_leaves(lock: &Path) -> SessionPlan {
    SessionPlan {
        writes: vec![(lock.to_str().unwrap().to_owned(), String::new())],
        ..SessionPlan::done("hello, world")
    }
}

fn workspace(harness: &Harness, claim: &Claim) -> (Result<Workspace, Stop>, Capture) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    captured(|| Cx::new(&mut setup, claim).workspace())
}

fn assert_removed_once(capture: &Capture, lock: &str, why: &str) {
    let logged = capture.named("git.stale_lock_removed");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0]["path"].ends_with(lock), "{logged:?}");
    assert!(logged[0]["why"].contains(why), "{logged:?}");
}

fn assert_left_alone(capture: &Capture, lock: &Path) {
    assert!(lock.exists());
    assert_eq!(capture.named("git.stale_lock_removed").len(), 0);
}

#[test]
fn a_unit_whose_session_left_an_index_lock_in_its_tree_lands_at_its_first_attempt() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    harness.plan(session_leaves(&index_lock_of_the_first_attempt(&harness)));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_land,
            &claim,
        )
    });
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let unit = harness.unit(&claim);
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_removed_once(
        &capture,
        "worktrees/unit-1-a1/index.lock",
        "none of whose jobs is running",
    );
}

#[test]
fn an_index_lock_a_running_job_of_the_attempt_could_hold_is_left_alone() {
    let harness = Harness::new();
    harness.check_ends(
        "server",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("fix the greeting");
    let lock = index_lock_of_the_first_attempt(&harness);
    harness.plan(session_leaves(&lock));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.start(
        &workspace,
        lane::Run {
            name: String::from("server"),
            command: vec![String::from("server")],
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )
    .unwrap();
    let (said, capture) = captured(|| cx.session(&workspace, &ask("say hello")));
    assert!(said.unwrap_err().to_string().contains("index.lock"));
    assert_left_alone(&capture, &lock);
}

fn work_then_review(cx: &mut Cx<'_>, before_the_review: impl FnOnce()) -> (Workspace, Reviewed) {
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("say hello")).unwrap() else {
        panic!("not done");
    };
    before_the_review();
    let review = ReviewAsk {
        prompt: String::from("Review the greeting."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    let reviewed = cx.review(&workspace, &candidate, &review).unwrap();
    (workspace, reviewed)
}

#[test]
fn a_review_resumed_after_its_reviewer_left_an_index_lock_still_undoes_the_reviewers_changes() {
    support::quiet_crashes();
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let lock = index_lock_of_the_first_attempt(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        writes: vec![
            (String::from("notes.txt"), String::from("I fixed it")),
            (lock.to_str().unwrap().to_owned(), String::new()),
        ],
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::says(Submitted::Pass, "fixed it for you")
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        work_then_review(&mut Cx::new(&mut setup, &claim), || {
            harness
                .clock
                .on_sleep(|_| std::panic::panic_any(support::CRASH));
        });
    }));
    assert!(crashed.is_err(), "the lane was meant to die in the review");
    harness.clock.clear_on_sleep();
    assert!(lock.exists());
    let reviewer = starts_of(&harness, "claude")[1].name.clone();
    harness.os.set(&reviewer, exited(0));

    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let ((workspace, reviewed), capture) =
        captured(|| work_then_review(&mut Cx::new(&mut setup, &claim), || {}));
    let Reviewed::NoVerdict { why } = reviewed else {
        panic!("{reviewed:?}");
    };
    assert!(why.contains("notes.txt"), "{why}");
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    assert_eq!(git(&workspace.path, &["status", "--porcelain"]), "");
    assert_removed_once(
        &capture,
        "worktrees/unit-1-a1/index.lock",
        "none of whose jobs is running",
    );
}

#[test]
fn work_a_lapsed_attempt_left_behind_an_index_lock_is_kept_by_the_next_attempt() {
    let harness = Harness::new();
    let lapsed = harness.claim("fix the greeting");
    let old_tree = workspace(&harness, &lapsed).0.unwrap().path;
    std::fs::write(old_tree.join("half.txt"), "half").unwrap();
    std::fs::write(index_lock_of_the_first_attempt(&harness), "").unwrap();
    harness.clock.advance(SignedDuration::from_mins(31));
    let next = harness.claim_next("new");
    let (made, capture) = workspace(&harness, &next);
    let new_tree = made.unwrap().path;
    assert_eq!(
        std::fs::read_to_string(new_tree.join("half.txt")).unwrap(),
        "half"
    );
    assert_removed_once(
        &capture,
        "worktrees/unit-1-a1/index.lock",
        "none of whose jobs is running",
    );
}

fn hands_back_while_the_sessions_git_holds_the_index(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    std::fs::write(workspace.path.join("half.txt"), "half").unwrap();
    let git_dir = git(&workspace.path, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(Path::new(&git_dir).join("index.lock"), "").unwrap();
    let said = cx.session(&workspace, &ask(&unit.body))?;
    Ok(Outcome::HandedBack {
        why: format!("{said:?}"),
    })
}

#[test]
fn an_index_lock_an_owners_session_may_hold_is_left_alone_and_its_tree_kept_until_it_is_gone() {
    let harness = Harness::new();
    let id = Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let claim = harness.take(id);
    let taken = harness.owners_session();
    harness.session_answers(&taken, vec![Answer::Says(Submitted::HandsBack)]);
    let lock = index_lock_of_the_first_attempt(&harness);
    let tree = lane::work_tree(&harness.state_dir, id, 1);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken);
    let (settled, capture) = captured(|| {
        lane::run(
            &mut setup,
            hands_back_while_the_sessions_git_holds_the_index,
            &claim,
        )
    });
    let Settle::Release { reason } = &settled.settle else {
        panic!("{settled:?}");
    };
    assert!(
        reason.contains(LEFT_WORK_NOT_COMMITTED) && reason.contains("index.lock"),
        "{reason}"
    );
    assert_left_alone(&capture, &lock);
    assert!(tree.join("half.txt").exists());
    assert_eq!(harness.unit(&claim).state, State::Queued);

    setup.taken_by = None;
    let (tidied, capture) = captured(|| lane::tidy(&mut setup).unwrap());
    assert!(!tidied.removed.contains(&tree), "{tidied:?}");
    assert_left_alone(&capture, &lock);
    assert!(tree.join("half.txt").exists());

    std::fs::remove_file(&lock).unwrap();
    let tidied = lane::tidy(&mut setup).unwrap();
    assert!(tidied.removed.contains(&tree), "{tidied:?}");
    let kept = format!("{}:half.txt", harness.branch(1));
    assert_eq!(git(&harness.root, &["show", &kept]), "half");
}

#[test]
fn a_fresh_lock_in_the_shared_repository_is_left_alone_and_the_fetch_fails() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    push_elsewhere(&harness.origin, "other.txt", "from elsewhere");
    let lock = lock_of_the_remote_branch(&harness);
    std::fs::write(&lock, "").unwrap();
    let (made, capture) = workspace(&harness, &claim);
    assert!(made.unwrap_err().to_string().contains("main.lock"));
    assert_left_alone(&capture, &lock);
}

#[test]
fn a_lock_in_the_shared_repository_older_than_the_git_limit_is_removed_and_the_fetch_succeeds() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    push_elsewhere(&harness.origin, "other.txt", "from elsewhere");
    let lock = lock_of_the_remote_branch(&harness);
    plant_older_than_the_limit(&lock);
    let (made, capture) = workspace(&harness, &claim);
    assert_eq!(made.unwrap().base, remote_head(&harness));
    assert!(!lock.exists());
    assert_removed_once(&capture, "refs/remotes/origin/main.lock", "older than 120s");
}
