#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use jiff::SignedDuration;
use lane::{
    ClaimKind, Clock, FilesCopies, FindingAnswer, FindingClaim, FindingStands, FoundInReview,
    HandedIn, Repo, ReviewAsked, ReviewFinding, ReviewNow, Reviewed, ReviewerOffer, Script,
    Settings, WorkerChoice, hand_in_review, settle_finding,
};
use support::Harness;
use support::owner_session::{OwnerSession, RUNNING};
use test_services::Scripted;

fn found(file: &str, finding: &str) -> FoundInReview {
    FoundInReview {
        file: file.to_owned(),
        finding: finding.to_owned(),
    }
}

fn answers(of: &[(i64, FindingStands, &str)]) -> Vec<FindingAnswer> {
    of.iter()
        .map(|(number, answer, reason)| FindingAnswer {
            number: *number,
            answer: *answer,
            reason: (*reason).to_owned(),
        })
        .collect()
}

fn lists_two() -> HandedIn {
    HandedIn::Fix {
        findings: vec![
            found("new.txt", "it greets nobody"),
            found("new.txt", "it has no mark"),
        ],
        answers: Vec::new(),
    }
}

fn passes_with(of: &[(i64, FindingStands, &str)]) -> HandedIn {
    HandedIn::Pass {
        report: String::from("read it"),
        answers: answers(of),
    }
}

fn claim(number: i64, claim: ClaimKind, reason: &str) -> FindingClaim {
    FindingClaim {
        number,
        claim,
        reason: reason.to_owned(),
    }
}

struct World {
    harness: Harness,
}

struct Asker<'a> {
    world: &'a World,
    session: OwnerSession<'a>,
    copies: FilesCopies,
}

impl World {
    fn new() -> World {
        let world = World {
            harness: Harness::new(),
        };
        world.git(&["checkout", "-q", "-b", "greets"]);
        world.writes("hello\n");
        world
    }

    fn git(&self, args: &[&str]) {
        support::git(&self.harness.root, args);
    }

    fn writes(&self, text: &str) {
        std::fs::write(self.harness.root.join("new.txt"), text).unwrap();
    }

    fn told(&self, name: &str) -> PathBuf {
        self.harness.dir.path().join(name)
    }

    fn heard(&self, name: &str) -> String {
        std::fs::read_to_string(self.told(name)).unwrap_or_default()
    }

    fn reviewer_says(&self, review: i64, says: HandedIn) {
        let db = self.harness.db.clone();
        let (prompt, refused) = (self.told("prompt"), self.told("refused"));
        let now = self.harness.clock.now();
        let os: &Scripted = &self.harness.os;
        os.on_start(move |job| {
            std::fs::copy(job.dir.parent().unwrap().join("prompt.md"), &prompt).unwrap();
            let id = uuid::Uuid::from_u128(support::STORE_ID);
            let mut store = store::Store::open(&db, id).unwrap();
            if let Err(error) = hand_in_review(&mut store, review, says.clone(), now) {
                std::fs::write(&refused, error.to_string()).unwrap();
            }
            vec![support::exited(0)]
        });
    }

    fn session(&self, holder: &str) -> Asker<'_> {
        let gate = support::run_check("gate", "gate");
        Asker {
            world: self,
            session: OwnerSession::new(&self.harness, &self.harness.root, holder, gate),
            copies: FilesCopies::new(),
        }
    }
}

impl Asker<'_> {
    fn asks(&mut self, wait: SignedDuration) -> ReviewNow {
        self.asks_with(wait, false)
    }

    fn asks_with(&mut self, wait: SignedDuration, restart: bool) -> ReviewNow {
        let Asker {
            session, copies, ..
        } = self;
        let repo = Repo::new(&session.harness.root);
        let settings = Settings::new(
            "owner",
            Vec::new(),
            support::first_build(),
            lane::Gh::on(lane::VirtualClock::new(support::start())),
        );
        let worker = Script {
            command: vec![String::from("reads")],
        };
        let offer = ReviewerOffer {
            prompt: "Look.",
            worker: &worker,
            choice: &WorkerChoice::default(),
            time_limit: SignedDuration::from_mins(30),
            submit_command: &[String::from("submit-review")],
            tools_command: None,
        };
        let asked = ReviewAsked {
            change_is_for: Some("A greeting."),
            wait,
            restart,
        };
        session.with_runner(|scope, runner, _, unanswered| {
            scope
                .ask_review(
                    runner,
                    (&repo, &settings),
                    &offer,
                    &asked,
                    copies,
                    unanswered,
                )
                .unwrap()
        })
    }

    fn is_told(&mut self) -> (Reviewed, Vec<ReviewFinding>) {
        verdict_of(self.asks(SignedDuration::from_mins(1)))
    }

    fn starts_a_review_that_keeps_reading(&mut self) {
        let os: &Scripted = &self.world.harness.os;
        os.on_start(|_| vec![RUNNING]);
        os.on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
        let now = self.asks(SignedDuration::ZERO);
        assert!(matches!(now, ReviewNow::Running { .. }), "{now:?}");
    }

    fn claims(&self, claims: &[FindingClaim]) -> Result<(), String> {
        let harness = &self.world.harness;
        self.session
            .scope
            .claim_findings(&mut harness.store(), claims, harness.clock.now())
            .map_err(|error| error.to_string())
    }

    fn stand(&self) -> Vec<(i64, String)> {
        self.session
            .scope
            .review_findings(&self.world.harness.store())
            .unwrap()
            .into_iter()
            .map(|finding| (finding.number, finding.state.to_string()))
            .collect()
    }
}

fn verdict_of(now: ReviewNow) -> (Reviewed, Vec<ReviewFinding>) {
    match now {
        ReviewNow::Ended {
            reviewed, findings, ..
        } => (reviewed, findings),
        other => panic!("{other:?}"),
    }
}

fn standing(of: &[(i64, &str)]) -> Vec<(i64, String)> {
    of.iter()
        .map(|(number, state)| (*number, (*state).to_owned()))
        .collect()
}

#[test]
fn a_second_review_that_accepts_one_of_two_claims_leaves_exactly_the_other_open_with_both_reasons()
{
    let world = World::new();
    let mut session = world.session("one");
    world.reviewer_says(1, lists_two());
    session.is_told();
    session
        .claims(&[
            claim(1, ClaimKind::Fixed, "it names the reader"),
            claim(2, ClaimKind::Disputed, "a greeting needs no mark"),
        ])
        .unwrap();
    assert_eq!(
        session.stand(),
        standing(&[(1, "claimed_fixed"), (2, "disputed")])
    );

    let says = HandedIn::Fix {
        findings: Vec::new(),
        answers: answers(&[
            (1, FindingStands::Settled, "it does"),
            (2, FindingStands::StillOpen, "the others have one"),
        ]),
    };
    world.reviewer_says(2, says);
    let (reviewed, findings) = session.is_told();
    assert!(matches!(reviewed, Reviewed::Fix { .. }), "{reviewed:?}");
    assert_eq!(session.stand(), standing(&[(2, "open")]));
    let words: Vec<String> = findings.iter().map(ReviewFinding::in_words).collect();
    for part in [
        "(settled)",
        "it names the reader",
        "Review 2 settled it: it does",
    ] {
        assert!(words[0].contains(part), "{words:?}");
    }
    for part in [
        "(open)",
        "The session disputed it: a greeting needs no mark",
        "Review 2 left it open: the others have one",
    ] {
        assert!(words[1].contains(part), "{words:?}");
    }
    let prompt = world.heard("prompt");
    let place = |part: &str| prompt.find(part).unwrap_or_else(|| panic!("{prompt}"));
    assert!(place("- Finding 1, new.txt") < place("## The earlier review"));
    assert!(place("- Finding 2, new.txt") < place("## The earlier review"));
}

#[test]
fn a_pass_that_leaves_a_claimed_finding_unanswered_is_no_verdict_and_the_finding_stays() {
    let world = World::new();
    let mut session = world.session("one");
    world.reviewer_says(1, lists_two());
    session.is_told();
    session
        .claims(&[claim(1, ClaimKind::Fixed, "it names the reader")])
        .unwrap();
    let before = standing(&[(1, "claimed_fixed"), (2, "open")]);

    let settled = FindingStands::Settled;
    let still_open = FindingStands::StillOpen;
    for (review, says, why) in [
        (2, passes_with(&[]), "no answer: 1, 2"),
        (3, passes_with(&[(2, settled, "fine")]), "no answer: 1."),
        (
            4,
            passes_with(&[(1, still_open, "no"), (2, settled, "fine")]),
            "answered still_open",
        ),
        (
            5,
            passes_with(&[(1, settled, "ok"), (2, settled, "ok"), (7, settled, "ok")]),
            "not given a finding 7",
        ),
    ] {
        world.reviewer_says(review, says);
        let (reviewed, _) = session.is_told();
        let Reviewed::NoVerdict { why: told } = reviewed else {
            panic!("{reviewed:?}");
        };
        assert!(told.contains("these earlier findings by number"), "{told}");
        let refused = world.heard("refused");
        assert!(refused.contains(why), "{refused}");
        assert_eq!(session.stand(), before);
    }

    world.reviewer_says(6, passes_with(&[(1, settled, "ok"), (2, settled, "ok")]));
    let (reviewed, _) = session.is_told();
    assert!(matches!(reviewed, Reviewed::Pass { .. }), "{reviewed:?}");
    assert_eq!(session.stand(), []);
}

#[test]
fn findings_are_kept_for_the_branch_whoever_asks_and_a_commit_leaves_them() {
    let world = World::new();
    world.reviewer_says(1, lists_two());
    world.session("one").is_told();
    world.git(&["add", "-A"]);
    world.git(&["commit", "-q", "-m", "the greeting"]);
    let mut another = world.session("another");
    let both_open = standing(&[(1, "open"), (2, "open")]);
    assert_eq!(another.stand(), both_open);

    world.git(&["checkout", "-q", "-b", "elsewhere"]);
    assert_eq!(another.stand(), []);
    let refused = another
        .claims(&[claim(1, ClaimKind::Fixed, "it names the reader")])
        .unwrap_err();
    assert!(refused.contains("those are none"), "{refused}");
    world.git(&["checkout", "-q", "greets"]);

    world.writes("hello, reader\n");
    let settled = FindingStands::Settled;
    world.reviewer_says(2, passes_with(&[(1, settled, "ok"), (2, settled, "ok")]));
    another.is_told();
    let prompt = world.heard("prompt");
    assert!(prompt.contains("-hello\n+hello, reader"), "{prompt}");
    assert_eq!(another.stand(), []);
}

#[test]
fn a_claim_made_while_the_review_read_earlier_files_waits_for_the_next_review() {
    let world = World::new();
    let mut session = world.session("one");
    world.reviewer_says(1, lists_two());
    session.is_told();

    world.writes("hello, you\n");
    session.starts_a_review_that_keeps_reading();
    world.harness.clock.suspend(SignedDuration::from_secs(5));
    session
        .claims(&[claim(1, ClaimKind::Fixed, "it names the reader now")])
        .unwrap();
    let still_open = FindingStands::StillOpen;
    let says = HandedIn::Fix {
        findings: Vec::new(),
        answers: answers(&[(1, still_open, "no name"), (2, still_open, "no mark")]),
    };
    world.harness.clock.suspend(SignedDuration::from_secs(5));
    let handed_in_at = world.harness.clock.now();
    hand_in_review(&mut world.harness.store(), 2, says, handed_in_at).unwrap();
    let (reviewed, findings) = verdict_of(session.asks(SignedDuration::from_mins(10)));
    assert!(matches!(reviewed, Reviewed::Fix { .. }), "{reviewed:?}");
    assert_eq!(
        session.stand(),
        standing(&[(1, "claimed_fixed"), (2, "open")])
    );
    let both_reasons = "The session said it is fixed: it names the reader now\n  Review 2 read the files from before that and left it open: no name";
    let told = findings[0].in_words();
    assert!(told.contains(both_reasons), "{told}");

    let settled = FindingStands::Settled;
    world.reviewer_says(3, passes_with(&[(1, settled, "ok"), (2, settled, "ok")]));
    session.is_told();
    let prompt = world.heard("prompt");
    assert!(prompt.contains(both_reasons), "{prompt}");
    assert_eq!(session.stand(), []);
}

#[test]
fn a_restart_keeps_what_the_review_had_handed_in_and_gives_it_to_the_new_one() {
    let world = World::new();
    let mut session = world.session("one");
    session.starts_a_review_that_keeps_reading();
    let now = world.harness.clock.now();
    hand_in_review(&mut world.harness.store(), 1, lists_two(), now).unwrap();

    world.writes("hello, reader\n");
    let says = HandedIn::Fix {
        findings: Vec::new(),
        answers: answers(&[
            (1, FindingStands::Settled, "it does"),
            (2, FindingStands::StillOpen, "no mark"),
        ]),
    };
    world.reviewer_says(2, says);
    let (reviewed, findings) = verdict_of(session.asks_with(SignedDuration::from_mins(1), true));
    assert_eq!(world.heard("refused"), "");
    assert!(matches!(reviewed, Reviewed::Fix { .. }), "{reviewed:?}");
    assert_eq!(findings.len(), 2);
    assert_eq!(session.stand(), standing(&[(2, "open")]));
    let prompt = world.heard("prompt");
    for given in [
        "- Finding 1, new.txt (open): it greets nobody",
        "- Finding 2, new.txt (open): it has no mark",
        "-hello\n+hello, reader",
    ] {
        assert!(prompt.contains(given), "no {given:?} in {prompt}");
    }
    assert!(session.copies.is_empty());
}

#[test]
fn a_restart_keeps_nothing_of_a_reviewer_that_changed_its_work_tree() {
    let world = World::new();
    let mut session = world.session("one");
    let tree = world.told("tree");
    world.harness.os.on_start(move |job| {
        std::fs::write(&tree, job.dir.to_str().unwrap()).unwrap();
        vec![RUNNING]
    });
    world
        .harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    session.asks(SignedDuration::ZERO);
    std::fs::write(PathBuf::from(world.heard("tree")).join("new.txt"), "bye\n").unwrap();
    let now = world.harness.clock.now();
    hand_in_review(&mut world.harness.store(), 1, lists_two(), now).unwrap();

    world.reviewer_says(2, passes_with(&[]));
    let (reviewed, _) = verdict_of(session.asks_with(SignedDuration::from_mins(1), true));
    assert!(matches!(reviewed, Reviewed::Pass { .. }), "{reviewed:?}");
    assert_eq!(session.stand(), []);
}

#[test]
fn a_person_settles_a_finding_once_and_the_next_review_is_not_asked_about_it() {
    let world = World::new();
    let mut session = world.session("one");
    world.reviewer_says(1, lists_two());
    session.is_told();
    let settles = |number: i64, reason: &str| {
        settle_finding(&mut world.harness.store(), number, reason, support::start())
            .map(|finding| finding.in_words())
            .map_err(|error| error.to_string())
    };
    assert!(settles(1, " ").unwrap_err().contains("why"));
    assert!(settles(9, "x").unwrap_err().contains("no review has"));
    let settled = settles(1, "it is meant so").unwrap();
    assert!(settled.contains("A person settled it: it is meant so"));
    assert!(settles(1, "again").unwrap_err().contains("already"));
    assert_eq!(session.stand(), standing(&[(2, "open")]));

    world.writes("hello, reader!\n");
    world.reviewer_says(2, passes_with(&[(2, FindingStands::Settled, "it has one")]));
    let (reviewed, _) = session.is_told();
    assert!(matches!(reviewed, Reviewed::Pass { .. }), "{reviewed:?}");
    assert!(!world.heard("prompt").contains("- Finding 1"));
}
