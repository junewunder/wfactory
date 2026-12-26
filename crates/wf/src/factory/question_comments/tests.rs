use std::fs;
use std::process::ExitCode;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Backoff, Gh, VirtualClock};
use serde_json::{Value, json};
use store::Store;
use tracker::{AskedBy, NewQuestion, Outside, QuestionOption, Tracker};

use super::{Factory, NAME, explain_local, round};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::{FactoryKnows, execute, open_store};
use crate::output::{Output, Render};
use crate::status::{Landers, status};

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let api = dir.path().join("api");
        fs::create_dir(&api).unwrap();
        let gh = Gh {
            program: dir.path().join("gh"),
            backoff: Backoff {
                file: Some(dir.path().join("github.json")),
                ..Backoff::default()
            },
            ..Gh::on(VirtualClock::new(now()))
        }
        .impatient();
        test_github::install_issue_api(&gh.program, &api).unwrap();
        Self { dir, gh }
    }

    fn store(&self, name: &str) -> Store {
        let path = self.dir.path().join(name);
        fs::create_dir_all(&path).unwrap();
        open_store(&path, now()).unwrap()
    }

    fn sync(&self, store: &mut Store) -> anyhow::Result<()> {
        round(store, self.dir.path(), &self.gh, now())
    }

    fn fault(&self, lands: bool) {
        fs::write(
            self.dir.path().join("api/fault"),
            json!({"write":1, "lands":lands}).to_string(),
        )
        .unwrap();
    }

    fn held(&self, file: &str) -> Vec<Value> {
        fs::read(self.dir.path().join("api").join(file))
            .map(|data| serde_json::from_slice(&data).unwrap())
            .unwrap_or_default()
    }
}

fn claim(store: &mut Store, key: &str) -> AskedBy {
    let claim = Tracker::new(store)
        .claim_outside(
            "lane",
            SignedDuration::from_mins(5),
            now(),
            &[Outside::new(key, "Choose a format", "work")],
        )
        .unwrap()
        .unwrap();
    AskedBy {
        unit: claim.unit.id,
        attempt: claim.attempt,
    }
}

fn ask(store: &mut Store, asked_by: Option<AskedBy>, detail: &str, changes: &str) {
    Tracker::new(store)
        .add_question(
            &NewQuestion {
                title: "Which format?",
                detail,
                options: &[
                    QuestionOption {
                        key: "old".into(),
                        label: "Keep it".into(),
                        changes: "No migration".into(),
                    },
                    QuestionOption {
                        key: "new".into(),
                        label: "Switch".into(),
                        changes: changes.into(),
                    },
                ],
                default: Some("old"),
                asked_by,
                ..NewQuestion::default()
            },
            now(),
        )
        .unwrap();
}

fn ask_on_issue(store: &mut Store) {
    let by = claim(store, "github:o/r#4");
    ask(store, Some(by), "Read @team's proposal", "Migrate the data");
}

fn cli(store: &Store, words: &[&str]) {
    let cli = FactoryCli::try_parse_from(["f", "tracker"].into_iter().chain(words.iter().copied()))
        .unwrap();
    let acting = cli.acting().unwrap();
    let FactoryCommand::Wf(command) = &cli.command else {
        panic!("expected a tracker command")
    };
    let code = execute(
        command,
        store.state_dir(),
        &now,
        0,
        &FactoryKnows::default(),
        &acting,
        Output::of(true),
    )
    .unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
}

#[test]
fn only_factories_that_opt_in_schedule_question_comments() {
    let factory = Factory::new("f");
    assert!(!factory.posts_questions());
    let interval = SignedDuration::from_mins(5);
    let factory = factory.posts_questions_every(interval);
    assert!(factory.posts_questions());
    let scheduled = crate::schedule::find(&factory.scheduled, NAME).unwrap();
    assert_eq!(scheduled.interval, interval);
}

#[test]
fn a_lost_post_is_found_on_a_later_page_and_the_cli_answer_edits_it_once() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.fault(true);
    assert!(world.sync(&mut store).is_err());
    drop(store);
    let mut store = world.store("state");
    let omit = world.dir.path().join("api/omit_last_page");
    fs::write(&omit, "").unwrap();
    assert!(
        world.sync(&mut store).is_err(),
        "wait for every page before deciding the marked comment is absent"
    );
    fs::remove_file(omit).unwrap();
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    assert_eq!(
        comments.len(),
        1,
        "find the existing marker before posting again"
    );
    assert_eq!(comments[0][0], "issues/4/comments");
    let body = comments[0][1].as_str().unwrap();
    for wanted in [
        "Which format?",
        "proposal",
        "old",
        "Keep it",
        "No migration",
        "new",
        "Switch",
        "Migrate the data",
        "Default: old",
    ] {
        assert!(body.contains(wanted), "{wanted} missing from {body}");
    }
    assert!(!body.contains("@team"));
    cli(
        &store,
        &[
            "answer",
            "1",
            "new",
            "--note",
            "time to migrate",
            "--by",
            "maintainer",
        ],
    );
    world.fault(true);
    assert!(world.sync(&mut store).is_err());
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    assert_eq!(comments.len(), 1);
    let edited = comments[0][1].as_str().unwrap();
    assert!(edited.starts_with(body));
    assert!(edited.contains("Answered by maintainer — new"));
    assert!(edited.contains("time to migrate"));
    let calls = world.held("calls");
    for method in ["POST", "PATCH"] {
        assert_eq!(
            calls.iter().filter(|call| call[3] == method).count(),
            1,
            "recover a lost {method} by looking at the marked comment"
        );
    }
    world.sync(&mut store).unwrap();
    assert_eq!(world.held("calls"), calls);
}

#[test]
fn the_issue_recorded_at_claim_is_used_even_with_a_factory_key() {
    let world = World::new();
    let mut store = world.store("state");
    let claim = Tracker::new(&mut store)
        .claim_outside_fenced(
            "lane",
            SignedDuration::from_mins(5),
            now(),
            &Outside::new("custom", "Choose a format", "work"),
            &tracker::NewFence {
                repo: "o/r".into(),
                issue: 7,
                claim: "a".repeat(40),
            },
        )
        .unwrap()
        .unwrap();
    let by = AskedBy {
        unit: claim.unit.id,
        attempt: claim.attempt,
    };
    ask(&mut store, Some(by), "Read the proposal", "Migrate");
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    assert_eq!(comments.len(), 1, "look up the issue recorded at claim");
    assert_eq!(comments[0][0], "issues/7/comments");
}

#[test]
fn two_stores_asking_the_same_question_on_one_issue_edit_only_their_own() {
    let world = World::new();
    let mut first = world.store("first");
    let mut second = world.store("second");
    ask_on_issue(&mut first);
    ask_on_issue(&mut second);
    world.sync(&mut first).unwrap();
    world.fault(true);
    assert!(world.sync(&mut second).is_err());
    let before = world.held("comments");
    assert_eq!(before.len(), 2);
    assert_ne!(before[0], before[1]);
    cli(&second, &["withdraw", "1", "--note", "a different plan"]);
    world.sync(&mut second).unwrap();
    let after = world.held("comments");
    assert_eq!(after.len(), 2);
    assert_eq!(before[0], after[0]);
    let edited = after[1][1].as_str().unwrap();
    assert!(
        edited.contains("Withdrawn by owner") && edited.contains("a different plan"),
        "{edited}"
    );
}

#[test]
fn github_refusing_a_post_does_not_delay_a_local_answer_or_post_a_closed_question() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.fault(false);
    assert!(world.sync(&mut store).is_err());
    cli(&store, &["answer", "1", "old", "--note", "no time"]);
    world.sync(&mut store).unwrap();
    assert!(world.held("comments").is_empty());
}

#[test]
fn only_issue_questions_without_private_text_can_reach_github_and_status_says_why() {
    let world = World::new();
    let mut store = world.store("state");
    ask(&mut store, None, "No unit", "Migrate");
    let local = claim(&mut store, "local");
    ask(&mut store, Some(local), "No issue", "Migrate");
    let issue = claim(&mut store, "github:o/r#4");
    ask(&mut store, Some(issue), "See /home/example/work", "Migrate");
    ask(&mut store, Some(issue), "See ~example/work", "Migrate");
    ask(&mut store, Some(issue), "See the plan", "Read $HOME/plan");
    let token = format!("ghp_{}", "abcdefgh1234".repeat(3));
    ask(&mut store, Some(issue), "See the options", &token);
    world.sync(&mut store).unwrap();
    assert!(world.held("calls").is_empty());
    let mut shown = status(
        &mut store,
        &test_services::Scripted::new(),
        now(),
        None,
        &Landers {
            branch: "main",
            scopes: None,
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        },
        None,
    )
    .unwrap();
    explain_local(&mut store, &mut shown.needs_the_owner).unwrap();
    let json = serde_json::to_value(&shown.needs_the_owner).unwrap();
    assert!(json["questions"][1].get("kept_local").is_none());
    for i in 2..5 {
        assert_eq!(
            json["questions"][i]["kept_local"],
            "contains a home directory path"
        );
    }
    let text = shown.human();
    for reason in ["a home directory path", "a token"] {
        assert!(
            text.contains(&format!("kept local because it contains {reason}")),
            "{text}"
        );
    }
    assert!(!text.contains(&token));
}

#[test]
fn private_answer_text_stays_local_even_when_the_question_is_public() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(
        &store,
        &["answer", "1", "old", "--note", "See /Users/example/file"],
    );
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    let body = comments[0][1].as_str().unwrap();
    assert!(body.contains("Answered by owner — old"));
    assert!(!body.contains("/Users/"));
}
