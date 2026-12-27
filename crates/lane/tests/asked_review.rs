#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use jobs::{Jobs, PLACE_LASTS_UNHEARD, Request, WaitForRoom};
use lane::{
    Clock, FilesCopies, HandedIn, Repo, ReviewAsked, ReviewNow, Reviewed, ReviewerOffer, Script,
    Settings, WorkerChoice, hand_in_review,
};
use support::Harness;
use support::owner_session::{OwnerSession, RUNNING};

const GRACE: SignedDuration = SignedDuration::from_secs(60);

struct Asks<'a> {
    session: OwnerSession<'a>,
    copies: FilesCopies,
}

impl Asks<'_> {
    fn waits(&mut self, wait: SignedDuration) -> ReviewNow {
        self.asks(wait, false)
    }

    fn asks(&mut self, wait: SignedDuration, restart: bool) -> ReviewNow {
        let worker = Script {
            command: vec![String::from("reads")],
        };
        self.asks_with(&worker, wait, restart)
    }

    fn asks_with(
        &mut self,
        worker: &dyn lane::Worker,
        wait: SignedDuration,
        restart: bool,
    ) -> ReviewNow {
        let Asks { session, copies } = self;
        let repo = Repo::new(&session.harness.root);
        let settings = Settings {
            submit_grace: GRACE,
            ..Settings::new(
                "owner",
                Vec::new(),
                support::first_build(),
                lane::Gh::on(lane::VirtualClock::new(support::start())),
            )
        };
        let tools = [String::from("wf"), String::from("mcp")];
        session.with_runner(|scope, runner, _, unanswered| {
            scope
                .ask_review(
                    runner,
                    (&repo, &settings),
                    &ReviewerOffer {
                        prompt: "Look.",
                        worker,
                        choice: &WorkerChoice::default(),
                        time_limit: SignedDuration::from_mins(30),
                        submit_command: &[String::from("submit-review")],
                        tools_command: worker.speaks_mcp().then_some(&tools),
                    },
                    &ReviewAsked {
                        change_is_for: Some("A greeting."),
                        wait,
                        restart,
                    },
                    copies,
                    unanswered,
                )
                .unwrap()
        })
    }
}

fn asks_about_a_change(harness: &Harness) -> Asks<'_> {
    std::fs::write(harness.root.join("new.txt"), "hello\n").unwrap();
    Asks {
        session: OwnerSession::of(harness),
        copies: FilesCopies::new(),
    }
}

fn begun(harness: &Harness) -> Asks<'_> {
    harness.os.on_start(|_| vec![RUNNING]);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut asks = asks_about_a_change(harness);
    let now = asks.waits(SignedDuration::ZERO);
    assert!(matches!(now, ReviewNow::Running { .. }), "{now:?}");
    asks
}

fn ends_with_reviewer_still_stopping(harness: &Harness) -> OwnerSession<'_> {
    drop(begun(harness));
    let mut replacement = OwnerSession::of(harness);
    harness.os.on_stop(|_| None);
    replacement.with_runner(|scope, runner, _, _| {
        assert_eq!(scope.stop_started(runner).unwrap().len(), 1);
    });
    replacement.scope.holder = None;
    replacement
}

#[test]
fn session_cleanup_waits_for_a_reviewer_still_stopping_even_after_a_server_change() {
    let harness = Harness::new();
    let mut session = ends_with_reviewer_still_stopping(&harness);
    let started = harness.os.starts().pop().unwrap();
    let tree = started.dir.clone();
    let os = harness.os.clone();
    let ends = harness.clock.now() + SignedDuration::from_secs(3);
    harness.clock.on_sleep(move |now| {
        assert!(
            started.dir.exists(),
            "keep the copy until the reviewer exits"
        );
        if now >= ends {
            os.set(
                &started.name,
                support::ended(os::How::Signaled { signal: 15 }),
            );
        }
    });
    session.with_runner(|scope, runner, _, _| {
        scope
            .stop_what_the_ended_server_still_started(runner)
            .unwrap();
        scope.remove_copies_after_session_end(runner, None).unwrap();
    });
    let state: String = harness
        .store()
        .sql()
        .unwrap()
        .query_row("SELECT state FROM asked_review", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        state, "no_verdict",
        "settle the review without another session"
    );
    assert!(!tree.exists(), "remove the copy once the review is settled");
}

#[test]
fn cleanup_leaves_a_reviewer_that_outlasts_the_stop_wait_for_another_look() {
    let harness = Harness::new();
    let mut session = ends_with_reviewer_still_stopping(&harness);
    let started = harness.os.starts().pop().unwrap();
    let before = harness.clock.now();
    harness.clock.on_sleep(move |now| {
        assert!(
            now.duration_since(before) < GRACE,
            "bound the wait for a stuck reviewer"
        );
    });
    session.with_runner(|scope, runner, _, _| {
        scope.remove_copies_after_session_end(runner, None).unwrap();
        assert!(
            started.dir.exists(),
            "keep the tree of a reviewer still running"
        );
        harness.os.set(&started.name, support::exited(0));
        scope.remove_copies_left(runner, None).unwrap();
        assert!(!started.dir.exists(), "settle the review once the job ends");
    });
}

#[test]
fn a_review_that_ends_between_cleanup_checks_keeps_its_copy_until_settled() {
    let harness = Harness::new();
    ends_with_reviewer_still_stopping(&harness);
    let started = harness.os.starts().pop().unwrap();
    harness.os.on_stop(|_| Some(support::exited(0)));
    let mut other = OwnerSession::of(&harness);
    other.with_runner(|scope, runner, _, _| {
        scope.remove_copies_left(runner, None).unwrap();
        assert!(
            started.dir.exists(),
            "leave the tree for the unsettled review"
        );
        scope.remove_copies_left(runner, None).unwrap();
        assert!(!started.dir.exists(), "remove the tree after settlement");
    });
}

#[test]
fn a_codex_review_keeps_its_temporary_folder_between_calls_until_the_job_ends() {
    let harness = Harness::new();
    harness.os.on_start(|_| vec![RUNNING]);
    let mut asks = asks_about_a_change(&harness);
    let worker = lane::Codex::new("test");
    let now = asks.asks_with(&worker, SignedDuration::ZERO, false);
    assert!(matches!(now, ReviewNow::Running { .. }), "{now:?}");
    let started = harness.os.starts().pop().unwrap();
    let dir = Path::new(&started.env["TMPDIR"]);
    assert!(
        dir.is_dir() && !dir.starts_with("/tmp"),
        "keep a private TMPDIR while Codex reviews"
    );
    harness
        .os
        .set(&started.name, support::ended(os::How::Exited { code: 1 }));
    let now = asks.asks_with(&worker, GRACE, false);
    assert!(matches!(now, ReviewNow::Ended { .. }), "{now:?}");
    assert!(
        !dir.exists(),
        "remove the reviewer's TMPDIR when its job ends"
    );
}

#[test]
fn a_reviewer_that_keeps_running_after_its_verdict_is_stopped_and_the_verdict_counts() {
    let harness = Harness::new();
    let mut asks = begun(&harness);
    let report = String::from("read it");
    let passed = HandedIn::Pass {
        report: report.clone(),
        answers: Vec::new(),
    };
    hand_in_review(&mut harness.store(), 1, passed, support::start()).unwrap();
    let now = asks.waits(GRACE.saturating_mul(3));
    let ReviewNow::Ended { reviewed, .. } = now else {
        panic!("{now:?}");
    };
    assert_eq!(reviewed, Reviewed::Pass { report });
    assert!(asks.copies.is_empty());
}

#[test]
fn a_reviewer_past_its_time_limit_is_stopped_and_gives_no_verdict() {
    let harness = Harness::new();
    let mut asks = begun(&harness);
    let now = asks.waits(SignedDuration::from_mins(31));
    let ReviewNow::Ended { reviewed, .. } = now else {
        panic!("{now:?}");
    };
    let Reviewed::NoVerdict { why } = reviewed else {
        panic!("{reviewed:?}");
    };
    assert!(why.contains("30m"), "{why}");
    assert!(asks.copies.is_empty());
}

type Reviewer = fn(&Path);

fn why_none(harness: &Harness, reviewer: Reviewer, exits: i32) -> String {
    let db = harness.db.clone();
    harness.os.on_start(move |job| {
        reviewer(&job.dir);
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        if exits == 0 {
            let report = String::from("read it");
            let passed = HandedIn::Pass {
                report,
                answers: Vec::new(),
            };
            hand_in_review(&mut store, 1, passed, support::start()).unwrap();
        }
        vec![support::exited(exits)]
    });
    let now = asks_about_a_change(harness).waits(SignedDuration::from_mins(1));
    match now {
        ReviewNow::Ended {
            reviewed: Reviewed::NoVerdict { why },
            ..
        } => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_verdict_does_not_count_when_the_reviewer_edited_added_removed_or_committed_a_file() {
    let writes: [(Reviewer, &str); 4] = [
        (
            |tree| std::fs::write(tree.join("new.txt"), "bye\n").unwrap(),
            "new.txt",
        ),
        (
            |tree| std::fs::write(tree.join("notes.txt"), "x\n").unwrap(),
            "notes.txt",
        ),
        (
            |tree| std::fs::remove_file(tree.join("new.txt")).unwrap(),
            "new.txt",
        ),
        (
            |tree| {
                support::git(tree, &["commit", "-q", "--allow-empty", "-m", "moved"]);
            },
            "HEAD moved from",
        ),
    ];
    for (writes, named) in writes {
        let why = why_none(&Harness::new(), writes, 0);
        assert!(why.contains("the reviewer changed its work tree"), "{why}");
        assert!(why.contains(named), "{why}");
    }
}

#[test]
fn an_asked_review_counts_edits_to_a_tracked_finder_file_but_omits_untracked_ones() {
    let harness = Harness::new();
    std::fs::write(harness.root.join(".DS_Store"), "fixture").unwrap();
    support::git(&harness.root, &["add", "-f", ".DS_Store"]);
    support::git(&harness.root, &["commit", "-q", "-m", "track fixture"]);
    let why = why_none(
        &harness,
        |tree| {
            support::git(tree, &["config", "core.excludesFile", "/dev/null"]);
            std::fs::write(tree.join(".DS_Store"), "edited fixture").unwrap();
            std::fs::write(tree.join("._name"), "sidecar").unwrap();
        },
        0,
    );
    assert!(why.contains("M .DS_Store"), "{why}");
    assert!(!why.contains("._name"), "{why}");
}

#[test]
fn a_reviewer_that_hands_nothing_in_gives_no_verdict_and_its_exit_is_named() {
    let why = why_none(&Harness::new(), |_| {}, 3);
    assert!(why.contains("without submitting pass or fix"), "{why}");
    assert!(why.contains("exit 3"), "{why}");
}

const GIB: u64 = 1 << 30;
const HOLDS_MEMORY: &str = "holds-memory";

fn a_merge_check_that_waits_for_memory(harness: &Harness) -> WaitForRoom<'static> {
    harness
        .os
        .set_available(os::Memory::Known { bytes: 20 * GIB });
    let needing = |gib, merge_check| Request {
        sandbox: None,
        command: vec![String::from(HOLDS_MEMORY)],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        merge_check,
        memory_max: None,
        memory_needed: Some(gib * GIB),
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        time_limit: None,
        tag: None,
    };
    let (mut store, now) = (harness.store(), harness.clock.now());
    let mut lander = Jobs::new(&mut store, &*harness.os);
    lander.launch(&needing(10, false), "lander", now).unwrap();
    let mut wait = WaitForRoom::new();
    lander
        .launch_or_wait(&needing(8, true), "lander", &mut wait, now)
        .unwrap_err();
    wait
}

fn reviewers_started(harness: &Harness) -> usize {
    let starts = harness.os.starts();
    let reviewers = starts.iter().filter(|spec| spec.command != [HOLDS_MEMORY]);
    reviewers.count()
}

fn asked_again_while_the_first_call_waits_for_room(
    restart: bool,
) -> (Arc<Harness>, ReviewNow, ReviewNow) {
    let harness = Arc::new(Harness::new());
    harness.os.on_start(|_| vec![RUNNING]);
    let _merge_check = a_merge_check_that_waits_for_memory(&harness);
    let mut first = asks_about_a_change(&harness);
    let other_call = Mutex::new(Some((first.session.scope.clone(), first.copies.clone())));
    let answered = Arc::new(Mutex::new(None));
    let (hooked, heard) = (Arc::downgrade(&harness), Arc::clone(&answered));
    harness.clock.on_sleep(move |_| {
        let (Some(harness), Some((scope, copies))) =
            (hooked.upgrade(), other_call.lock().unwrap().take())
        else {
            return;
        };
        let has_room = || {
            let no_longer_in_line = PLACE_LASTS_UNHEARD + SignedDuration::from_secs(1);
            harness.clock.advance(no_longer_in_line);
        };
        if restart {
            has_room();
        }
        let mut session = OwnerSession::of(&harness);
        session.scope = scope;
        let mut second = Asks { session, copies };
        *heard.lock().unwrap() = Some(second.asks(SignedDuration::ZERO, restart));
        has_room();
    });
    let waited = first.waits(SignedDuration::from_mins(10));
    drop(first);
    harness.clock.clear_on_sleep();
    let second = answered.lock().unwrap().take().unwrap();
    (harness, waited, second)
}

#[test]
fn a_call_made_while_another_waits_for_room_for_the_reviewer_leaves_that_review_to_start() {
    let (harness, first, second) = asked_again_while_the_first_call_waits_for_room(false);
    assert!(
        !matches!(second, ReviewNow::Ended { .. } | ReviewNow::Running { .. }),
        "the second call has no verdict and no reviewer to tell of: {second:?}"
    );
    let ReviewNow::Running { review, .. } = first else {
        panic!("{first:?}");
    };
    assert_eq!(reviewers_started(&harness), 1);
    let passed = HandedIn::Pass {
        report: String::from("read it"),
        answers: Vec::new(),
    };
    hand_in_review(&mut harness.store(), review.id, passed, support::start()).unwrap();
}

#[test]
fn a_review_started_over_while_it_waits_for_room_never_starts_its_reviewer() {
    let (harness, first, second) = asked_again_while_the_first_call_waits_for_room(true);
    let ReviewNow::Running { review, .. } = second else {
        panic!("{second:?}");
    };
    let ReviewNow::Ended {
        review: set_aside,
        reviewed: Reviewed::NoVerdict { why },
        ..
    } = first
    else {
        panic!("{first:?}");
    };
    assert_ne!(set_aside.id, review.id);
    assert!(why.contains("started the review over"), "{why}");
    assert_eq!(reviewers_started(&harness), 1);
}
