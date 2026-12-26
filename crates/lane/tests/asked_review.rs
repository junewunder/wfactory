#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::SignedDuration;
use lane::{
    FilesCopies, HandedIn, Repo, ReviewAsked, ReviewNow, Reviewed, ReviewerOffer, Script, Settings,
    WorkerChoice, hand_in_review,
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
        let worker = Script {
            command: vec![String::from("reads")],
        };
        session.with_runner(|scope, runner, _, unanswered| {
            scope
                .ask_review(
                    runner,
                    (&repo, &settings),
                    &ReviewerOffer {
                        prompt: "Look.",
                        worker: &worker,
                        choice: &WorkerChoice::default(),
                        time_limit: SignedDuration::from_mins(30),
                        submit_command: &[String::from("submit-review")],
                        tools_command: None,
                    },
                    &ReviewAsked {
                        change_is_for: Some("A greeting."),
                        wait,
                        restart: false,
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
fn a_reviewer_that_hands_nothing_in_gives_no_verdict_and_its_exit_is_named() {
    let why = why_none(&Harness::new(), |_| {}, 3);
    assert!(why.contains("without submitting pass or fix"), "{why}");
    assert!(why.contains("exit 3"), "{why}");
}
