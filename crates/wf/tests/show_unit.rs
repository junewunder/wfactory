#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

const CENTRAL_EUROPE: &str = "CET-1CEST,M3.5.0,M10.5.0/3";
const URL: &str = "https://github.com/o/r/pull/9";
const BLOCK: [&str; 4] = [
    "pull request: ",
    "branch: ",
    "work tree: ",
    "last session's output: ",
];

struct Checkout {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Checkout {
    fn new() -> Checkout {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let checkout = Checkout { _temp: temp, root };
        checkout.git(&["init", "-q", "-b", "main"]);
        checkout.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        checkout
    }

    fn state(&self) -> PathBuf {
        self.root.join(".wf")
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.root, args)
    }

    fn wf_from(&self, dir: &Path, args: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), &self.root)
            .args(args)
            .current_dir(dir)
            .env("WF_STATE_DIR", self.state())
            .env("TZ", CENTRAL_EUROPE)
            .output()
            .unwrap();
        assert!(output.status.success(), "wf {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn wf(&self, args: &[&str]) -> String {
        self.wf_from(&self.root, args)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.wf(&["--json", "tracker", "show", "1"])).unwrap()
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        rusqlite::Connection::open(self.state().join("state.db"))
            .unwrap()
            .execute(sql, params)
            .unwrap();
    }

    fn branch(&self) -> String {
        rusqlite::Connection::open(self.state().join("state.db"))
            .unwrap()
            .query_row("SELECT name FROM branch WHERE unit = 1", [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn step(&self, seq: u32, kind: &str, result: Option<Value>) {
        self.sql(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, '{}', 0)",
            (seq, kind),
        );
        if let Some(result) = result {
            self.sql(
                "UPDATE effect SET result = ?1, ended_at = 0 WHERE seq = ?2",
                (result.to_string(), seq),
            );
        }
    }

    fn session(&self, seq: u32) -> PathBuf {
        let output = self.root.join(format!("session-{seq}.jsonl"));
        std::fs::write(&output, "said\n").unwrap();
        self.step(seq, "session", None);
        self.sql(
            "INSERT INTO job (name, tag, state, spec, launched_at) VALUES (?1, ?1, 'running', ?2, 0)",
            (
                format!("t1.a1.s{seq}"),
                json!({ "command": ["c"], "output": output }).to_string(),
            ),
        );
        output
    }

    fn claimed_with_a_work_tree(&self) -> PathBuf {
        self.wf(&["tracker", "add", "Paint the shed"]);
        self.wf(&["tracker", "claim", "--holder", "lane"]);
        let tree = self.state().join("work").join("unit-1-a1");
        self.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            &self.branch(),
            tree.to_str().unwrap(),
        ]);
        git_in(&tree, &["commit", "-q", "--allow-empty", "-m", "work"]);
        tree
    }
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn show_reads_issue_people_from_each_claim_and_omits_them_on_older_units() {
    let checkout = Checkout::new();
    let state = checkout.state();
    std::fs::create_dir_all(&state).unwrap();
    let mut store = store::Store::open(&state.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let now = jiff::Timestamp::UNIX_EPOCH;
    let issue = tracker::Outside::new("github:o/r#1", "Fix", "issue");
    for approver in [None, Some("first"), Some("second")] {
        let mut tracker =
            tracker::Tracker::new(&mut store).with_issue_people(approver.map(|login| {
                tracker::IssuePeople {
                    asked_by: "reporter".into(),
                    approved_by: login.into(),
                }
            }));
        let claim = tracker
            .claim_outside(
                "lane",
                jiff::SignedDuration::from_mins(1),
                now,
                std::slice::from_ref(&issue),
            )
            .unwrap()
            .unwrap();
        tracker
            .let_go(claim.unit.id, claim.attempt, "retry", now)
            .unwrap();
        let text = checkout.wf(&["tracker", "show", "1"]);
        let json = checkout.json();
        if let Some(login) = approver {
            assert!(
                text.contains(&format!("asked by: reporter\napproved by: {login}")),
                "{text}"
            );
            assert_eq!(json["approved_by"], login);
            assert_eq!(json["asked_by"], "reporter");
            assert!(
                text.contains("approved by first"),
                "keep the earlier approval in the history: {text}"
            );
        } else {
            assert!(
                !text.contains("asked by") && !text.contains("approved by"),
                "{text}"
            );
            assert!(json.get("approved_by").is_none() && json.get("asked_by").is_none());
        }
    }
}

fn block(shown: &str) -> Vec<&str> {
    shown
        .lines()
        .filter(|line| BLOCK.iter().any(|starts| line.starts_with(starts)))
        .collect()
}

#[test]
fn a_claimed_unit_names_its_pull_request_branch_work_tree_and_last_sessions_output() {
    let checkout = Checkout::new();
    let tree = checkout.claimed_with_a_work_tree();
    checkout.session(1);
    let output = checkout.session(2);
    checkout.step(3, "session", None);
    checkout.sql(
        "INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at) VALUES (1, 'o/r', 7, ?1, 9, ?2, 0)",
        ("a".repeat(40), URL),
    );
    let head = git_in(&tree, &["rev-parse", "HEAD"]);
    let branch = checkout.branch();
    let lines = [
        String::from("title: Paint the shed"),
        format!("pull request: {URL}"),
        format!("branch: {branch} at {head}"),
        format!("work tree: {}", tree.display()),
        format!("last session's output: {}", output.display()),
        String::from("kind: unit"),
    ];
    let elsewhere = tempfile::tempdir().unwrap();
    for dir in [checkout.root.as_path(), elsewhere.path()] {
        let shown = checkout.wf_from(dir, &["tracker", "show", "1"]);
        let under_the_title: Vec<&str> = shown.lines().skip(1).take(6).collect();
        assert_eq!(under_the_title, lines, "{shown}");
    }
    assert!(tree.is_dir() && output.is_file());
    let shown = checkout.json();
    assert_eq!(shown["pull_request"], json!({ "number": 9, "url": URL }));
    assert_eq!(shown["branch"], json!({ "name": branch, "commit": head }));
    assert_eq!(shown["work_tree"], json!(tree));
    assert_eq!(shown["last_session_output"], json!(output));
}

#[test]
fn what_is_gone_after_a_landing_is_not_named_and_the_pull_request_a_step_opened_is() {
    let checkout = Checkout::new();
    let tree = checkout.claimed_with_a_work_tree();
    checkout.session(1);
    let output = checkout.session(2);
    checkout.step(3, "pull_request", Some(json!({ "number": 9, "url": URL })));
    checkout.git(&["worktree", "remove", "--force", tree.to_str().unwrap()]);
    checkout.git(&["branch", "-q", "-D", &checkout.branch()]);
    checkout.wf(&["tracker", "finish", "1", "--attempt", "1"]);
    let show = || checkout.wf(&["tracker", "show", "1"]);
    let pull_request = format!("pull request: {URL}");
    let session = format!("last session's output: {}", output.display());
    assert_eq!(block(&show()), [&pull_request, &session]);
    std::fs::remove_file(&output).unwrap();
    assert_eq!(block(&show()), [&pull_request]);
    let shown = checkout.json();
    for gone in ["branch", "work_tree", "last_session_output"] {
        assert!(shown.get(gone).is_none(), "{gone}: {shown}");
    }
}

#[test]
fn a_unit_that_never_had_a_branch_shows_none_of_the_block() {
    let checkout = Checkout::new();
    checkout.wf(&["tracker", "add", "Paint the shed"]);
    let shown = checkout.wf(&["tracker", "show", "1"]);
    assert_eq!(block(&shown), [""; 0], "{shown}");
}

#[test]
fn times_are_local_in_the_text_told_apart_when_an_hour_comes_twice_and_as_they_were_in_json() {
    let checkout = Checkout::new();
    checkout.wf(&["tracker", "add", "Paint the shed"]);
    for need in ["after:2026-07-01T12:00:00Z", "after:2999-12-01T12:00:00Z"] {
        checkout.wf(&["tracker", "need", "1", need]);
    }
    checkout.sql(
        "INSERT INTO probe (name, arg, checked_at, why) VALUES ('dry', 'paint', 1793361600000, 'wet since 2026-10-29T01:02:03Z')",
        [],
    );
    checkout.sql("INSERT INTO need (unit, on_probe) VALUES (1, 1)", []);
    checkout.sql("UPDATE unit SET created_at = 1792888200123", []);
    for (event, at) in [
        ("park", 1_792_888_200_123_i64),
        ("unpark", 1_792_891_800_456),
    ] {
        checkout.wf(&["tracker", event, "1"]);
        checkout.sql(
            "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, detail)
             SELECT machine, subject, ?1, from_state, event, to_state, 'told', detail
             FROM transition ORDER BY id DESC LIMIT 1",
            [at],
        );
    }
    let shown = checkout.wf(&["tracker", "show", "1"]);
    for line in [
        "created: 2026-10-25 02:30:00 CEST",
        "needed after:2026-07-01T14:00:00+02:00 (passed), met",
        "waits on after:2999-12-01T13:00:00+01:00 (not yet)",
        "waits on probe:dry:paint (not met when checked at 2026-10-30 13:00:00 CET: wet since 2026-10-29T01:02:03Z)",
    ] {
        assert!(shown.lines().any(|said| said == line), "{line} in {shown}");
    }
    let rows: Vec<&str> = shown
        .lines()
        .filter(|line| line.contains("  told  "))
        .map(|line| line.split_once("  ").unwrap().0)
        .collect();
    assert_eq!(
        rows,
        ["2026-10-25 02:30:00 CEST", "2026-10-25 02:30:00 CET"],
        "{shown}"
    );
    let json = checkout.json();
    assert_eq!(json["unit"]["created_at"], "2026-10-25T00:30:00.123Z");
    assert_eq!(json["needs"][0]["on"]["at"], "2026-07-01T12:00:00Z");
}
