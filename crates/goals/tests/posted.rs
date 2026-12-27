#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::Duration;

use goals::{
    DigestTarget, Fact, Listed, Listing, OnRecord, Places, Posting, Report, Sources, Wrote, report,
};
use lane::{Backoff, Gh, VirtualClock, WordsFrom};
use store::Store;
use tracker::NewQuestion;
use wf::{Holds, Timestamp, Tracker, Value, json};

const CREATES: &str = "POST repos/o/r/issues/4/comments";
const EDITS_THE_FIRST: &str = "PATCH repos/o/r/issues/comments/1";

struct World {
    dir: tempfile::TempDir,
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn target(notify_decisions: bool) -> DigestTarget {
    DigestTarget {
        repo: String::from("o/r"),
        issue: 4,
        notify_decisions,
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["state", "api"] {
            std::fs::create_dir(world.at(folder)).unwrap();
        }
        test_github::install_issue_api(&world.at("gh"), &world.at("api")).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn report(&self) -> Report {
        let listing = Listing {
            read_at: now(),
            repo: String::from("o/r"),
            limit: 100,
            issues: vec![Listed {
                number: 1,
                url: String::from("https://github.test/o/r/issues/1"),
                state: String::from("open"),
                title: Some(String::from("Release on Fridays")),
                reason: None,
                parent: None,
                created_at: Some(now()),
                closed_at: None,
            }],
        };
        let sources = Sources {
            demonstrated: &|_| Fact::None,
            landed: &|_| Fact::None,
            active: &|_| Holds::NotHeld,
        };
        let experiments = OnRecord::in_checkout(self.dir.path()).unwrap();
        let places = Places::of(&self.at("state"), Some(self.dir.path())).unwrap();
        report(
            &self.at("state"),
            "factory",
            &places,
            &listing,
            &sources,
            Ok(&experiments),
            None,
        )
        .unwrap()
    }

    fn posts(&self, to: &DigestTarget, posting: Posting) -> wf::anyhow::Result<Vec<Wrote>> {
        let gh = Gh {
            program: self.at("gh"),
            backoff: Backoff {
                file: Some(self.at("github.json")),
                patience: Duration::ZERO,
                ..Backoff::default()
            },
            words_from: WordsFrom::SignedInAccount,
            ..Gh::on(VirtualClock::new(now()))
        };
        let report = self.report();
        let to_the_factory = (&report, "factory");
        let root = self.dir.path();
        let writes = to.post(&gh, root, &self.at("state"), to_the_factory, posting)?;
        Ok(writes.into_iter().map(|write| write.what).collect())
    }

    fn held(&self, name: &str) -> Vec<Value> {
        std::fs::read(self.at("api").join(name))
            .map(|held| serde_json::from_slice(&held).unwrap())
            .unwrap_or_default()
    }

    fn holds(&self, name: &str, value: &Value) {
        std::fs::write(self.at("api").join(name), value.to_string()).unwrap();
    }

    fn comments(&self) -> Vec<String> {
        let text = |comment: &Value| comment[1].as_str().unwrap().to_owned();
        self.held("comments").iter().map(text).collect()
    }

    fn writes(&self) -> Vec<String> {
        self.held("calls")
            .iter()
            .filter(|call| call[1] != "graphql")
            .map(|call| {
                assert_eq!([&call[0], &call[1], &call[2]], ["api", "--silent", "-X"]);
                format!(
                    "{} {}",
                    call[3].as_str().unwrap(),
                    call[4].as_str().unwrap()
                )
            })
            .collect()
    }

    fn needs_a_decision(&self, title: &str) {
        let question = NewQuestion {
            title,
            ..NewQuestion::default()
        };
        let state = self.at("state/state.db");
        Tracker::new(&mut Store::open(&state, uuid::Uuid::nil()).unwrap())
            .add_question(&question, now())
            .unwrap();
    }
}

#[test]
fn the_digest_is_one_comment_edited_when_it_changed_and_left_alone_when_not() {
    let world = World::new();
    let posts = || world.posts(&target(false), Posting::Writes).unwrap();
    assert_eq!(posts(), [Wrote::NewDigest]);
    let digest = world.report().digest("factory").text;
    assert!(world.comments()[0].ends_with(&digest));
    assert_eq!(posts(), []);

    world.needs_a_decision("Ask @keeper which <!-- key?");
    assert_eq!(posts(), [Wrote::EditedDigest]);
    assert_eq!(posts(), []);
    assert_eq!(world.writes(), [CREATES, EDITS_THE_FIRST]);
    let comments = world.comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(comments[0].contains("which <\u{200b}!-- key? (q:1)"));
    assert!(!comments[0].contains("@keeper"), "{comments:?}");
}

#[test]
fn a_new_decision_adds_one_comment_only_when_told_to() {
    let world = World::new();
    let notifies = || world.posts(&target(true), Posting::Writes);
    world.needs_a_decision("Which day?");
    assert_eq!(notifies().unwrap(), [Wrote::NewDigest]);

    world.needs_a_decision("Which key?");
    world.needs_a_decision("Which hall?");
    let would = world.posts(&target(true), Posting::OnlyShows).unwrap();
    assert_eq!(would, [Wrote::NewDecisions, Wrote::EditedDigest]);
    assert_eq!(world.writes(), [CREATES]);
    assert_eq!(notifies().unwrap(), would);
    assert_eq!(notifies().unwrap(), []);
    let comments = world.comments();
    assert_eq!(comments.len(), 2, "{comments:?}");
    let named = ["Which day?", "Which key?", "Which hall?"].map(|it| comments[1].contains(it));
    assert_eq!(named, [false, true, true], "{comments:?}");

    world.needs_a_decision("Which door?");
    let quiet = world.posts(&target(false), Posting::Writes).unwrap();
    assert_eq!(quiet, [Wrote::EditedDigest]);
    assert_eq!(notifies().unwrap(), []);
}

#[test]
fn a_decision_told_before_the_digest_could_not_be_edited_is_not_told_again() {
    let world = World::new();
    let notifies = || world.posts(&target(true), Posting::Writes);
    notifies().unwrap();
    world.needs_a_decision("Which key?");
    world.holds("fault", &json!({"write": 2, "lands": false}));
    notifies().unwrap_err();
    assert_eq!(world.comments().len(), 2);
    assert_eq!(notifies().unwrap(), [Wrote::EditedDigest]);
    assert_eq!(world.comments().len(), 2);
}

#[test]
fn a_digest_whose_answer_was_lost_is_found_and_one_by_another_account_is_not_touched() {
    let world = World::new();
    let theirs = "<!-- wf goals digest: -->\n\nMine";
    world.holds("comments", &json!([["issues/4/comments", theirs]]));
    world.holds("comments_by_others", &json!([1]));
    world.holds("fault", &json!({"write": 1, "lands": true}));
    let posts = || world.posts(&target(false), Posting::Writes);
    posts().unwrap_err();
    assert_eq!(posts().unwrap(), []);
    assert_eq!(world.writes(), [CREATES]);
    assert_eq!(world.comments()[0], theirs);
}

#[test]
fn a_digest_for_a_reader_stays_in_the_state_directory() {
    let world = World::new();
    world.holds("permission", &json!("READ"));
    let why = world
        .posts(&target(true), Posting::Writes)
        .unwrap_err()
        .to_string();
    let path = why.split_once("Draft kept at ").unwrap().1;
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains("wf goals digest")
    );
    assert!(world.writes().is_empty());
}
