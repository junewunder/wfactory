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
        round(store, self.dir.path(), &self.gh, &now)
    }

    fn save(&self, file: &str, value: Value) {
        fs::write(self.dir.path().join("api").join(file), value.to_string()).unwrap();
    }

    fn reply(&self, body: &str, writer: &str, editor: Option<&str>) {
        let mut comments = self.held("comments");
        let account = |name: &str| json!({"login": name, "__typename": "User"});
        comments.push(json!(["issues/4/comments", body, {
            "viewerDidAuthor": writer == "keeper",
            "author": account(writer),
            "editor": editor.filter(|name| !name.is_empty()).map(account),
            "lastEditedAt": editor.map(|_| "2026-01-01T00:00:00Z"),
        }]));
        self.save("comments", json!(comments));
    }

    fn posted(&self) -> String {
        self.held("comments")[0][1].as_str().unwrap().to_owned()
    }

    fn command(&self, ending: &str) -> String {
        self.posted()
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("wf answer ") && line.ends_with(ending))
            .unwrap()
            .to_owned()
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

fn question_from_first_attempt(approver: &str) -> String {
    let world = World::new();
    let mut store = world.store("state");
    let outside = Outside::new("github:o/r#4", "Choose a format", "work");
    let take = |store: &mut Store, login: &str| {
        Tracker::new(store)
            .with_issue_people(Some(tracker::IssuePeople {
                asked_by: "reporter".into(),
                approved_by: login.into(),
            }))
            .claim_outside(
                "lane",
                SignedDuration::from_mins(5),
                now(),
                std::slice::from_ref(&outside),
            )
            .unwrap()
            .unwrap()
    };
    let first = take(&mut store, approver);
    let by = AskedBy {
        unit: first.unit.id,
        attempt: first.attempt,
    };
    Tracker::new(&mut store)
        .let_go(by.unit, by.attempt, "retry", now())
        .unwrap();
    let _next = take(&mut store, "second");
    ask(&mut store, Some(by), "Read @team's proposal", "Migrate");
    world.sync(&mut store).unwrap();
    let question = Tracker::new(&mut store).questions().unwrap().remove(0);
    let recipient = (approver != "unknown")
        .then(|| (approver.to_owned(), approver.eq_ignore_ascii_case("keeper")));
    assert_eq!(
        tracker::asked_of(store.sql().unwrap(), &question)
            .unwrap()
            .map(|asked| (asked.login, asked.you)),
        recipient
    );
    world.held("comments")[0][1].as_str().unwrap().to_owned()
}

#[test]
fn the_account_that_posts_the_question_can_itself_be_the_requested_approver() {
    let body = question_from_first_attempt("Keeper");
    assert!(body.contains("@Keeper"), "{body}");
}

#[test]
fn a_question_mentions_only_the_approver_of_the_attempt_that_asked_it() {
    let body = question_from_first_attempt("first");
    assert!(body.contains("@first"), "{body}");
    for absent in ["@reporter", "@second", "@team"] {
        assert!(!body.contains(absent), "{body}");
    }
}

#[test]
fn a_question_with_a_known_opener_but_no_known_approver_mentions_nobody() {
    let body = question_from_first_attempt("unknown");
    for absent in ["@unknown", "@reporter", "@second", "@team"] {
        assert!(!body.contains(absent), "{body}");
    }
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
fn news_returns_to_the_question_after_posting_or_keeping_it_local() {
    let interval = SignedDuration::from_mins(5);
    let factory = Factory::new("f").posts_questions_every(interval);
    let news = |store: &mut Store, after, when| {
        let args = crate::cli::NewsArgs {
            after: Some(after),
            since: None,
            wait: None,
            upto: None,
            attended_by: None,
        };
        factory
            .news_asked(&args, store, when, &crate::factory::SystemClock, &|| {})
            .unwrap()
    };
    for (approver, detail, refused) in [
        ("Keeper", "Which format?", false),
        ("reviewer", "Read $HOME/plan", false),
        ("reviewer", "Which format?", true),
        ("unknown", "Which format?", false),
    ] {
        let world = World::new();
        let mut store = world.store("state");
        tracker::Runs::new(&mut store)
            .up(
                &tracker::Up {
                    lanes: Some(1),
                    ..tracker::Up::default()
                },
                now(),
            )
            .unwrap();
        let claimed = Tracker::new(&mut store)
            .with_issue_people(Some(tracker::IssuePeople {
                asked_by: "reporter".into(),
                approved_by: approver.into(),
            }))
            .claim_outside(
                "lane",
                SignedDuration::from_hours(1),
                now(),
                &[Outside::new("github:o/r#4", "Choose a format", "work")],
            )
            .unwrap()
            .unwrap();
        let by = AskedBy {
            unit: claimed.unit.id,
            attempt: claimed.attempt,
        };
        ask(&mut store, Some(by), detail, "Migrate");
        let immediate = approver == "unknown";
        let pending = news(
            &mut store,
            tracker::Cursor::START,
            now() + SignedDuration::from_secs(15),
        );
        assert_eq!(pending.woke, immediate, "{pending:?}");
        assert_eq!(pending.cursor.question, 1);
        if refused {
            world.save("permission", json!("READ"));
        }
        let posted = now() + interval;
        assert_eq!(
            round(&mut store, world.dir.path(), &world.gh, &|| posted).is_err(),
            refused
        );
        let read = news(&mut store, pending.cursor, posted + tracker::SETTLED_AFTER);
        assert_eq!(read.woke, !immediate, "{read:?}");
        let told = if immediate { &pending } else { &read };
        assert_eq!(told.items.len(), 1, "{told:?}");
        assert_eq!(told.items[0].item.kind, tracker::NewsKind::QuestionAsked);
        assert_eq!(
            round(&mut store, world.dir.path(), &world.gh, &|| posted
                + interval)
            .is_err(),
            refused
        );
        let again = news(
            &mut store,
            read.cursor,
            posted + interval + tracker::SETTLED_AFTER,
        );
        assert!(!again.woke, "tell once, including after retries: {again:?}");
    }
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
        edited.contains("Withdrawn by the operator") && edited.contains("a different plan"),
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
    let shown = shown(&mut store, &world);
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
    assert!(body.contains("Answered by the operator — old"));
    assert!(!body.contains("/Users/"));
}

fn shown(store: &mut Store, world: &World) -> crate::status::Status {
    let mut shown = status(
        store,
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
    explain_local(store, Some(world.dir.path()), &mut shown.needs_the_owner).unwrap();
    shown
}

#[test]
fn a_deleted_issue_retries_only_its_own_question_until_it_is_settled() {
    let world = World::new();
    let mut store = world.store("state");
    fs::write(world.dir.path().join("api/deleted_issue"), "7").unwrap();
    let missing = claim(&mut store, "github:o/r#7");
    ask(&mut store, Some(missing), "Which account?", "Migrate");
    ask_on_issue(&mut store);
    assert!(world.sync(&mut store).is_err());
    assert_eq!(world.held("comments").len(), 1);
    let first = world.held("calls").len();
    drop(store);
    let mut store = world.store("state");
    assert!(world.sync(&mut store).is_err());
    let calls = world.held("calls");
    assert_eq!(
        calls.len(),
        first + 2,
        "poll both open questions and retry the missing issue alone"
    );
    assert_eq!(
        calls[first + 1].as_array().unwrap().last().unwrap(),
        "number=7"
    );
    cli(&store, &["withdraw", "1", "--note", "obsolete"]);
    world.sync(&mut store).unwrap();
    let calls = world.held("calls");
    assert_eq!(calls.len(), first + 4, "combine retry and settlement");
    world.sync(&mut store).unwrap();
    let later = world.held("calls");
    assert_eq!(
        later.len(),
        calls.len() + 1,
        "retire the settled question on the deleted issue"
    );
    assert_eq!(
        later.last().unwrap().as_array().unwrap().last().unwrap(),
        "number=4"
    );
}

#[test]
fn a_missing_repository_ends_retries_only_once_the_question_is_settled() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    fs::write(
        world.dir.path().join("api/refuse_comment_read"),
        "GraphQL: Could not resolve to a Repository with the name 'o/r'. (repository)",
    )
    .unwrap();
    assert!(world.sync(&mut store).is_err());
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    world.sync(&mut store).unwrap();
    let calls = world.held("calls");
    world.sync(&mut store).unwrap();
    assert_eq!(
        world.held("calls"),
        calls,
        "retire the settled edit when GitHub cannot resolve the repository"
    );
}

#[test]
fn a_temporary_graphql_failure_retries_the_settled_edit() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    let refusal = world.dir.path().join("api/refuse_comment_read");
    fs::write(
        &refusal,
        "GraphQL: Something went wrong while executing your query. (repository)",
    )
    .unwrap();
    assert!(world.sync(&mut store).is_err());
    fs::remove_file(refusal).unwrap();
    world.sync(&mut store).unwrap();
    assert!(
        world.posted().contains("keep it"),
        "retry the settled edit after GitHub recovers"
    );
}

#[test]
fn a_locked_conversation_ends_retries_of_a_settled_edit() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    fs::write(
        world.dir.path().join("api/refuse_write"),
        "This conversation has been locked (HTTP 403)",
    )
    .unwrap();
    world.sync(&mut store).unwrap();
    let calls = world.held("calls");
    assert_eq!(calls.last().unwrap()[3], "PATCH");
    world.sync(&mut store).unwrap();
    assert_eq!(world.held("calls"), calls);
}

#[test]
fn a_rate_limited_settlement_is_retried_after_the_wait() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    let refusal = world.dir.path().join("api/refuse_write");
    fs::write(
        &refusal,
        "HTTP 403: You have exceeded a secondary rate limit.",
    )
    .unwrap();
    assert!(world.sync(&mut store).is_err());
    fs::remove_file(refusal).unwrap();
    world.gh.clock.sleep(SignedDuration::from_hours(2));
    world.sync(&mut store).unwrap();
    assert!(
        world.held("comments")[0][1]
            .as_str()
            .unwrap()
            .contains("keep it")
    );
}

#[test]
fn web_routes_and_files_can_be_posted_but_root_and_home_project_folders_stay_local() {
    let world = World::new();
    let mut store = world.store("state");
    let by = claim(&mut store, "github:o/r#4");
    ask(
        &mut store,
        Some(by),
        "Should GET /users/search return 404?",
        "Move web/home/page.tsx to web/root/page.tsx",
    );
    ask(
        &mut store,
        Some(by),
        "Read projects/-home-ann-repo",
        "Migrate",
    );
    ask(&mut store, Some(by), "Read /root/x", "Migrate");
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    assert_eq!(comments.len(), 1);
    assert!(comments[0][1].as_str().unwrap().contains("/users/search"));
    let status = shown(&mut store, &world);
    let questions = status.needs_the_owner.questions;
    assert_eq!(questions[0].kept_local, None);
    for question in [&questions[1], &questions[2]] {
        assert_eq!(question.kept_local, Some("contains a home directory path"));
    }
    let url = "https://a.example/home/page";
    cli(&store, &["answer", "1", "old", "--note", url]);
    world.sync(&mut store).unwrap();
    assert!(world.held("comments")[0][1].as_str().unwrap().contains(url));
}

#[test]
fn checkout_and_work_tree_secrets_stay_out_of_questions_and_answer_notes() {
    let world = World::new();
    let mut store = world.store("state");
    let by = claim(&mut store, "github:o/r#4");
    let root = world.dir.path();
    let tree = lane::work_tree(store.state_dir(), by.unit, by.attempt);
    let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
    for (dir, value) in [
        (root, "plum-otter-lantern"),
        (tree.as_path(), "amber-fjord-kite"),
    ] {
        fs::create_dir_all(dir).unwrap();
        git.run(dir, &["init", "-q"]).unwrap();
        fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        fs::write(dir.join(".env"), format!("SERVICE_TOKEN={value}\n")).unwrap();
        ask(
            &mut store,
            Some(by),
            &format!("The service refuses {value}, which account should I use?"),
            "Migrate",
        );
    }
    let words = root.join("words");
    fs::write(&words, "saffron\n").unwrap();
    git.run(
        root,
        &["config", "wf.keptOutWords", words.to_str().unwrap()],
    )
    .unwrap();
    ask(&mut store, Some(by), "Read the proposal", "Use saffron");
    ask(&mut store, Some(by), "Read the proposal", "Migrate");
    world.sync(&mut store).unwrap();
    assert_eq!(
        world.held("comments").len(),
        1,
        "keep questions with checkout secrets local"
    );
    let status = shown(&mut store, &world);
    for line in &status.needs_the_owner.questions[..3] {
        assert_eq!(line.kept_local, Some("contains a token or another secret"));
    }
    cli(
        &store,
        &[
            "answer",
            "4",
            "new",
            "--note",
            "The service accepts plum-otter-lantern",
        ],
    );
    world.sync(&mut store).unwrap();
    let comments = world.held("comments");
    assert!(
        comments[0][1]
            .as_str()
            .unwrap()
            .contains("(note kept local)")
    );
    for secret in ["plum-otter-lantern", "amber-fjord-kite", "saffron"] {
        assert!(
            !serde_json::to_string(&world.held("calls"))
                .unwrap()
                .contains(secret)
        );
    }
}

#[test]
fn the_first_approved_reply_releases_work_once_and_records_its_writer_and_link() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    let reference = tracker::QuestionRef::Id(tracker::QuestionId(1));
    let mut tracker = Tracker::new(&mut store);
    let unit = tracker
        .add_unit(
            &tracker::NewUnit {
                title: "Use the format",
                kind: "work",
                needs: &[tracker::On::Question(reference.clone())],
                ..Default::default()
            },
            now(),
        )
        .unwrap();
    assert!(!tracker.claimable(now()).unwrap().contains(&unit));
    world.sync(&mut store).unwrap();
    world.save("approvers", json!(["keeper", "another"]));
    world.reply(
        &format!("{}\r\n\r\nmigrate this week", world.command(" new")),
        "keeper",
        Some("another"),
    );
    world.reply(&world.command(" old"), "another", None);
    world.fault(true);
    assert!(
        world.sync(&mut store).is_err(),
        "lose the edit after recording the decision"
    );
    assert!(
        fs::read(store.state_dir().join("question-comments.lock"))
            .unwrap()
            .is_empty(),
        "keep question and reply text out of the lock file even when an edit fails"
    );
    drop(store);
    let mut store = world.store("state");
    world.sync(&mut store).unwrap();
    let mut tracker = Tracker::new(&mut store);
    assert!(tracker.claimable(now()).unwrap().contains(&unit));
    assert!(matches!(
        tracker.answer(&reference, Some("old"), "too late", now()),
        Err(tracker::Error::AlreadyResolved { .. })
    ));
    let answers = tracker.answers(unit).unwrap();
    let tracker::Reply::Answered {
        option: Some(option),
        note,
        github: Some(source),
    } = &answers[0].reply
    else {
        panic!("deliver the option, note and GitHub source to the unit: {answers:?}")
    };
    assert_eq!(option.key, "new");
    assert_eq!(note, "migrate this week");
    assert_eq!(source.login, "keeper");
    assert_eq!(
        source.url,
        "https://github.test/o/r/issues/4#issuecomment-2"
    );
    let posted = world.posted();
    assert!(posted.contains("Answered by keeper — new"), "{posted}");
    assert!(
        posted.contains("Reply 3") && posted.contains("first decision stands"),
        "{posted}"
    );
    assert!(
        !posted.contains("Reply 2]"),
        "do not reject the accepted reply on retry"
    );
    assert_eq!(
        world
            .held("calls")
            .iter()
            .filter(|call| call[3] == "PATCH")
            .count(),
        1
    );
    let (count, actor): (i64, String) = store.sql().unwrap().query_row(
        "SELECT count(*), actor FROM transition WHERE machine = 'question' AND event = 'answer'",
        [], |row| Ok((row.get(0)?, row.get(1)?))
    ).unwrap();
    assert_eq!((count, actor), (1, "keeper".to_owned()));
}

#[test]
fn permissions_are_fresh_for_both_accounts_and_a_session_cannot_answer_as_its_maintainer() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    let command = world.command(" new");
    world.save("approvers", json!(["visitor"]));
    let roles = lane::Roles::new(&world.gh, world.dir.path(), "o/r");
    assert!(roles.of("visitor").unwrap().may_approve());
    world.save("approvers", json!(["keeper"]));
    world.reply("b looks risky", "keeper", None);
    world.reply(&format!("Only discussing this\n{command}"), "keeper", None);
    world.reply(&command, "visitor", Some("keeper"));
    world.reply(
        &format!("{command}\n\n<!-- wf wrote this -->"),
        "keeper",
        None,
    );
    world.reply(&command, "keeper", Some("visitor"));
    world.reply(&command, "keeper", Some(""));
    world.reply(&command.replace(" new", " unoffered"), "keeper", None);
    world.sync(&mut store).unwrap();
    assert!(
        Tracker::new(&mut store).questions().unwrap()[0]
            .resolution
            .is_none()
    );
    let posted = world.posted();
    for reason in [
        "writer has no",
        "factory's mark",
        "last editor has no",
        "cannot identify the last editor",
        "option keys",
    ] {
        assert!(posted.contains(reason), "explain {reason} in {posted}");
    }
    assert_eq!(posted.matches("did not count").count(), 6, "{posted}");
    world.sync(&mut store).unwrap();
    assert_eq!(world.posted(), posted);
    assert_eq!(
        world
            .held("calls")
            .iter()
            .filter(|call| call[3] == "PATCH")
            .count(),
        1
    );
}

#[test]
fn free_text_belongs_to_one_stores_question_and_must_follow_its_post() {
    let world = World::new();
    let mut first = world.store("first");
    let mut second = world.store("second");
    for store in [&mut first, &mut second] {
        let by = claim(store, "github:o/r#4");
        Tracker::new(store)
            .add_question(
                &NewQuestion {
                    title: "What should we call it?",
                    asked_by: Some(by),
                    ..Default::default()
                },
                now(),
            )
            .unwrap();
        world.sync(store).unwrap();
    }
    world.save("approvers", json!(["decider"]));
    let template = world.command("[your answer]");
    let answer = template.replace("[your answer]", "A short title");
    world.reply(&answer, "decider", None);
    let mut comments = world.held("comments");
    comments.rotate_right(1);
    world.save("comments", json!(comments));
    world.sync(&mut first).unwrap();
    assert!(
        Tracker::new(&mut first).questions().unwrap()[0]
            .resolution
            .is_none()
    );
    world.reply(&template, "decider", None);
    world.reply(&answer, "decider", None);
    world.sync(&mut first).unwrap();
    let edited = world.held("comments");
    assert!(
        edited[1][1]
            .as_str()
            .unwrap()
            .contains("give your answer on the first line")
    );
    world.sync(&mut first).unwrap();
    assert_eq!(
        world.held("comments"),
        edited,
        "preserve the reason an earlier reply did not count"
    );
    world.sync(&mut second).unwrap();
    assert!(matches!(
        &Tracker::new(&mut first).questions().unwrap()[0].resolution,
        Some(tracker::Resolution::Answered { chosen: None, note, .. }) if note == "A short title"
    ));
    assert!(
        Tracker::new(&mut second).questions().unwrap()[0]
            .resolution
            .is_none()
    );
}

#[test]
fn a_local_decision_stands_when_a_reply_arrives_before_the_next_poll() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(&store, &["answer", "1", "old", "--note", "already decided"]);
    world.save("approvers", json!(["decider"]));
    world.reply(&world.command(" new"), "decider", None);
    world.sync(&mut store).unwrap();
    let posted = world.posted();
    assert!(
        posted.contains("Answered by the operator — old")
            && posted.contains("Reply 2")
            && posted.contains("already settled"),
        "{posted}"
    );
}

#[test]
fn ten_open_questions_on_ten_issues_take_one_read_per_poll_when_each_fits_one_page() {
    let world = World::new();
    let mut store = world.store("state");
    for number in 1..=10 {
        let by = claim(&mut store, &format!("github:o/r#{number}"));
        ask(&mut store, Some(by), "Which format?", "Switch");
    }
    world.sync(&mut store).unwrap();
    assert_eq!(world.held("comments").len(), 10);
    world.save("calls", json!([]));
    world.sync(&mut store).unwrap();
    let calls = world.held("calls");
    assert_eq!(calls.len(), 1, "batch the ten issues in one GraphQL call");
    let query = calls[0][3].as_str().unwrap();
    for number in 1..=10 {
        assert!(
            query.contains(&format!("issue(number:{number})")),
            "read every open issue in {query}"
        );
    }
    assert!(
        query.contains("author{") && query.contains("editor{") && query.contains("lastEditedAt"),
        "{query}"
    );
    let comments = world.held("comments");
    let command = comments[3][1]
        .as_str()
        .unwrap()
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("wf answer ") && line.ends_with(" new"))
        .unwrap();
    world.save("approvers", json!(["decider"]));
    world.reply(command, "Decider", None);
    world.sync(&mut store).unwrap();
    let questions = Tracker::new(&mut store).questions().unwrap();
    assert_eq!(
        questions.iter().filter(|q| q.resolution.is_some()).count(),
        1
    );
    let question = questions.iter().find(|q| q.id.0 == 4).unwrap();
    assert!(
        matches!(
            &question.resolution,
            Some(tracker::Resolution::Answered { chosen: Some(key), github: Some(source), .. })
                if key == "new" && source.login == "Decider"
        ),
        "take a copied option line from the right issue and preserve the writer's login"
    );
}

#[test]
fn keep_a_question_locally_when_permission_is_unknown() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.save("permission", Value::Null);
    let why = world.sync(&mut store).unwrap_err().to_string();
    assert!(why.contains("Draft kept at"), "{why}");
    assert!(world.held("comments").is_empty());
}

#[test]
fn losing_write_access_retires_the_settled_edit_after_keeping_the_draft() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    let posted = world.posted();
    world.save("permission", json!("READ"));
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    world.sync(&mut store).unwrap();
    let calls = world.held("calls");
    assert!(calls.last().unwrap().to_string().contains("OwnPermission"));
    assert_eq!(world.posted(), posted);
    let draft = fs::read_dir(store.state_dir().join("drafts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(draft.path())
            .unwrap()
            .contains("keep it")
    );
    world.sync(&mut store).unwrap();
    assert_eq!(
        world.held("calls"),
        calls,
        "Retire a settled edit denied by GitHub"
    );
}

#[test]
fn a_failed_permission_lookup_retries_the_settled_edit() {
    let world = World::new();
    let mut store = world.store("state");
    ask_on_issue(&mut store);
    world.sync(&mut store).unwrap();
    cli(&store, &["answer", "1", "old", "--note", "keep it"]);
    let permission = world.dir.path().join("api/permission");
    fs::write(&permission, "invalid json").unwrap();
    assert!(world.sync(&mut store).is_err());
    assert!(!world.posted().contains("keep it"));
    fs::remove_file(permission).unwrap();
    world.sync(&mut store).unwrap();
    assert!(world.posted().contains("keep it"));
}
