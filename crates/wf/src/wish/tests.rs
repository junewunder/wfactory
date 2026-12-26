use std::path::Path;

use jiff::SignedDuration;
use lane::{LaneKind, Repo, TakeFailed};
use machines::unit::State;
use serde_json::{Value, json};
use tracker::{FiledAs, Outside, Tracker, Wait};

use super::{AlreadyOpen, Wished, WishedIn, Wishes};
use crate::mcp::Served;
use crate::mcp::for_tests::{every_job_runs, owner_session, serving};
use crate::tool_answer::Sent;

const SESSION: &str = "a-session";
const ITEMS: &str = "items.json";
const LOSES_THE_ANSWER: &str = "loses-the-answer";
const CLAIM_FAILS: &str = "claim-fails";
const WORDS: &str = "  fold the map pls \n\n twice ";

const WISHES: Wishes = Wishes {
    already_open: |at, wished| Ok(already_open(at.root, wished)),
    file,
};

fn items(root: &Path) -> Vec<Value> {
    std::fs::read(root.join(ITEMS)).map_or_else(
        |_| Vec::new(),
        |text| serde_json::from_slice(&text).unwrap(),
    )
}

fn adds_an_item(root: &Path, title: &str, words: &str) -> FiledAs {
    let mut all = items(root);
    let key = format!("task-{}", all.len() + 1);
    all.push(json!({"key": key, "title": title, "words": words}));
    std::fs::write(root.join(ITEMS), json!(all).to_string()).unwrap();
    FiledAs {
        key,
        shown: title.to_owned(),
    }
}

fn already_open(root: &Path, wished: &Wished<'_>) -> AlreadyOpen {
    let mut found = AlreadyOpen::default();
    for item in items(root) {
        let filed = FiledAs {
            key: item["key"].as_str().unwrap().to_owned(),
            shown: item["title"].as_str().unwrap().to_owned(),
        };
        if item["title"] == wished.title {
            if item["words"] == wished.words {
                found.this_wish = Some(filed.clone());
            }
            found.close.push(filed);
        }
    }
    found
}

fn file(at: &WishedIn<'_>, wished: &Wished<'_>) -> Result<FiledAs, String> {
    let filed = adds_an_item(at.root, wished.title, wished.words);
    match std::fs::remove_file(at.root.join(LOSES_THE_ANSWER)) {
        Ok(()) => Err(String::from("the answer was lost")),
        Err(_) => Ok(filed),
    }
}

fn kind() -> LaneKind {
    LaneKind::new("tasks", |take| {
        if take.checkout().join(CLAIM_FAILS).exists() {
            return Err(TakeFailed::Tracker(String::from("the tracker is away")));
        }
        let offered: Vec<Outside> = if take.is_of_a_wish()? {
            items(take.checkout())
                .iter()
                .map(|item| Outside::new(item["key"].as_str().unwrap(), "a task", "task"))
                .collect()
        } else {
            Vec::new()
        };
        take.claim_first(offered)
    })
}

struct World {
    dir: tempfile::TempDir,
    os: test_services::Scripted,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
            os: every_job_runs(),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn call(&self, wishes: Option<Wishes>, arguments: Value) -> Sent {
        let mut server = serving(owner_session(true), self.root(), &self.os);
        if let Served::Owner(owner) = &mut server.session
            && let Some(taking) = &mut owner.taking
        {
            taking.holder = Some(String::from(SESSION));
            taking.lease = SignedDuration::from_hours(1);
            taking.repo = Repo::new(self.root());
            taking.kinds = vec![kind()];
            taking.wishes = wishes;
        }
        server.take(arguments).within_limit()
    }

    fn wishes(&self, none_of: &[&str]) -> Sent {
        self.call(
            Some(WISHES),
            json!({
                "wish": {
                    "title": "Fold the map",
                    "why": "It is too big.",
                    "words": WORDS,
                    "none_of": none_of
                },
                "wait_seconds": 0
            }),
        )
    }

    fn with_tracker<T>(&self, asks: impl FnOnce(&mut Tracker<'_>) -> T) -> T {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let mut store = crate::commands::open_store(self.root(), now).unwrap();
        asks(&mut Tracker::new(&mut store))
    }

    fn held(&self) -> Vec<Option<String>> {
        self.with_tracker(|tracker| {
            let held = tracker.held_by(SESSION).unwrap();
            held.into_iter().map(|claim| claim.unit.key).collect()
        })
    }
}

#[test]
fn one_call_files_the_persons_words_and_gives_the_session_its_unit() {
    let world = World::new();
    let sent = world.wishes(&[]);
    assert!(!sent.refused, "{sent:?}");
    assert!(
        sent.text
            .contains("words are filed as task-1: Fold the map."),
        "{sent:?}"
    );
    assert_eq!(items(world.root())[0]["words"], WORDS);
    assert_eq!(world.held(), [Some(String::from("task-1"))]);
    let again = world.wishes(&[]);
    assert!(!again.refused, "{again:?}");
    assert_eq!(items(world.root()).len(), 1);
}

#[test]
fn a_unit_given_back_is_left_by_lanes_and_the_same_call_takes_it_again() {
    let world = World::new();
    world.wishes(&[]);
    world.with_tracker(|tracker| {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let claim = tracker.held_by(SESSION).unwrap().remove(0);
        let unit = tracker
            .let_go(claim.unit.id, claim.attempt, "handed back", now)
            .unwrap();
        assert_eq!(unit.state, State::Queued);
        let polled = tracker.claim("lane-1", SignedDuration::from_mins(1), now);
        assert_eq!(polled.unwrap(), Err(Wait::Empty));
    });
    assert!(world.held().is_empty());
    assert!(!world.wishes(&[]).refused);
    assert_eq!(world.held().len(), 1);
    assert_eq!(items(world.root()).len(), 1);
}

#[test]
fn a_claim_that_fails_after_the_filing_names_the_item_and_the_same_call_files_no_second_one() {
    let world = World::new();
    let fails = world.root().join(CLAIM_FAILS);
    std::fs::write(&fails, "").unwrap();
    for _ in 0..2 {
        let sent = world.wishes(&[]);
        assert!(sent.refused, "{sent:?}");
        assert!(
            sent.text.contains("task-1 (Fold the map)")
                && sent.text.contains("the tracker is away"),
            "{sent:?}"
        );
        assert_eq!(items(world.root()).len(), 1);
    }
    std::fs::remove_file(fails).unwrap();
    assert!(!world.wishes(&[]).refused);
    assert_eq!(world.held().len(), 1);
    assert_eq!(items(world.root()).len(), 1);
}

#[test]
fn an_item_whose_filing_was_not_confirmed_is_found_by_the_same_call() {
    let world = World::new();
    std::fs::write(world.root().join(LOSES_THE_ANSWER), "").unwrap();
    let lost = world.wishes(&[]);
    assert!(
        lost.refused && lost.text.contains("the answer was lost"),
        "{lost:?}"
    );
    let found = world.wishes(&[]);
    assert!(!found.refused, "{found:?}");
    assert_eq!(items(world.root()).len(), 1);
}

#[test]
fn a_close_open_item_is_named_and_nothing_is_filed_until_the_session_says_it_is_not_meant() {
    let world = World::new();
    adds_an_item(world.root(), "Fold the map", "someone's words");
    let sent = world.wishes(&[]);
    assert!(
        sent.refused
            && sent.text.contains("task-1: Fold the map")
            && sent.text.contains(r#"none_of set to ["task-1"]"#),
        "{sent:?}"
    );
    assert_eq!(items(world.root()).len(), 1);
    assert!(world.held().is_empty());
    let sent = world.wishes(&["task-1"]);
    assert!(!sent.refused, "{sent:?}");
    assert_eq!(world.held(), [Some(String::from("task-2"))]);
}

#[test]
fn a_wish_with_a_part_missing_or_beside_a_unit_files_nothing() {
    let world = World::new();
    let wish =
        |title: &str, why: &str, words: &str| json!({"title": title, "why": why, "words": words});
    for (arguments, says) in [
        (json!({"wish": wish("two\nlines", "why", "words")}), "title"),
        (json!({"wish": wish("title", " ", "words")}), "why"),
        (json!({"wish": wish("title", "why", " \n")}), "words"),
        (
            json!({"wish": wish("title", "why", "words"), "unit": "7"}),
            "not both",
        ),
    ] {
        let sent = world.call(Some(WISHES), arguments);
        assert!(sent.refused && sent.text.contains(says), "{sent:?}");
    }
    assert!(items(world.root()).is_empty());
}

#[test]
fn a_factory_that_does_not_ask_for_wishes_serves_take_as_before() {
    let world = World::new();
    let server = |wishes| {
        let mut server = serving(owner_session(true), world.root(), &world.os);
        if let Served::Owner(owner) = &mut server.session
            && let Some(taking) = &mut owner.taking
        {
            taking.wishes = wishes;
        }
        (crate::owner_take::TOOL.offer)(&server).unwrap()
    };
    let (without, with) = (server(None), server(Some(WISHES)));
    let names = |tool: &Value| -> Vec<String> {
        let properties = tool["inputSchema"]["properties"].as_object().unwrap();
        properties.keys().cloned().collect()
    };
    assert_eq!(names(&without), ["unit", "bring_commits", "wait_seconds"]);
    assert!(!without.to_string().contains("wish"), "{without}");
    assert!(names(&with).contains(&String::from("wish")));
    let refused = world.call(None, json!({"wish": {}}));
    assert!(refused.refused, "{refused:?}");
    assert!(items(world.root()).is_empty());
}
