#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{FencePullRequest, NewFence, Outside, PULL_REQUEST_LANDED_STEP, Tracker};
use wf::{Value, json};

const FAKE_GH: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$1 $2" >> calls
case "$1 $2" in
"issue list") echo "$*" > asked; cat issues ;;
"api graphql") cat writers ;;
*) exit 1 ;;
esac
"#;

struct Checkout {
    dir: tempfile::TempDir,
}

fn url(number: u64) -> String {
    format!("https://github.com/o/r/issues/{number}")
}

fn issue(number: u64, title: &str, body: &str, state: &str, parent: Option<&str>) -> Value {
    let parent = parent.map(
        |title| json!({"id": "I_1", "number": 1, "state": "OPEN", "title": title, "url": url(1)}),
    );
    json!({"id": format!("I_{number}"), "number": number, "title": title, "body": body, "state": state, "url": url(number), "parent": parent})
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(checkout.at().join("bin")).unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        ] {
            let ran = Command::new("git")
                .args(args)
                .current_dir(checkout.at())
                .status()
                .unwrap();
            assert!(ran.success(), "git {args:?}");
        }
        let asked = "Release on Fridays";
        let issues = json!([
            issue(4, "Tidy up", "Dust gathers.", "OPEN", None),
            issue(3, "Tidy up", "", "OPEN", Some(asked)),
            issue(2, "Sign the archive", "", "CLOSED", Some(asked)),
            issue(
                1,
                asked,
                "Users wait\r\ntoo long.\r\n\r\nMore.",
                "OPEN",
                None
            ),
        ]);
        let keeper = json!({"login": "keeper", "__typename": "User"});
        let writers: Vec<Value> = (1..=4)
            .map(|n| json!({"id": format!("I_{n}"), "author": keeper, "editor": null, "lastEditedAt": null}))
            .collect();
        let answer = json!({"data": {"viewer": keeper, "nodes": writers}});
        let bin = checkout.at().join("bin");
        std::fs::write(bin.join("issues"), issues.to_string()).unwrap();
        std::fs::write(bin.join("writers"), answer.to_string()).unwrap();
        os::write_program(bin.join("gh"), FAKE_GH).unwrap();
        checkout
    }

    fn at(&self) -> &Path {
        self.dir.path()
    }

    fn runs(&self, args: &[&str]) -> Output {
        let path = std::env::var_os("PATH").unwrap();
        let path = std::iter::once(self.at().join("bin")).chain(std::env::split_paths(&path));
        Command::new(env!("CARGO_BIN_EXE_wfactory"))
            .args(args)
            .current_dir(self.at())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("WF_STATE_DIR", self.at().join("state"))
            .env("WF_GITHUB_FILE", self.at().join("github.json"))
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .output()
            .unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let ran = self.runs(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn lands_on_the_second_attempt(&self, number: u64) -> i64 {
        let database = self.at().join("state/state.db");
        let mut store = Store::open(&database, uuid::Uuid::from_u128(1)).unwrap();
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let key = wf::issue_key("o/r", number);
        let candidate = Outside::new(&key, "Sign the archive", "issue");
        let fence = NewFence {
            repo: String::from("o/r"),
            issue: number,
            claim: "c".repeat(40),
        };
        let mut attempt = 0;
        let mut unit = None;
        for _ in 0..2 {
            let mut tracker = Tracker::new(&mut store);
            if let Some(unit) = unit {
                tracker.escalate(unit, attempt, "it failed", now).unwrap();
                tracker.requeue(unit, "again", now).unwrap();
            }
            let claim = tracker
                .claim_outside_fenced(
                    "lane",
                    SignedDuration::from_mins(5),
                    now,
                    &candidate,
                    &fence,
                )
                .unwrap()
                .unwrap();
            attempt = claim.attempt;
            unit = Some(claim.unit.id);
        }
        let unit = unit.unwrap();
        let opened = FencePullRequest {
            number: 12,
            url: String::from("https://github.com/o/r/pull/12"),
        };
        Tracker::new(&mut store)
            .fence_opened(unit, attempt, &opened)
            .unwrap();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?3, '{\"commit\":\"abc123\"}', 0)",
            rusqlite::params![unit.0, attempt, PULL_REQUEST_LANDED_STEP],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = '\"abc123\"', ended_at = 0 WHERE unit = ?1",
            [unit.0],
        )
        .unwrap();
        unit.0
    }
}

impl Checkout {
    fn store(&self) -> Store {
        let database = self.at().join("state/state.db");
        Store::open(&database, uuid::Uuid::from_u128(1)).unwrap()
    }

    fn lands(&self, number: u64) {
        let mut store = self.store();
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let candidate = Outside::new(&wf::issue_key("o/r", number), "Work", "issue");
        let mut tracker = Tracker::new(&mut store);
        let claim = tracker
            .claim_outside("lane", SignedDuration::from_mins(5), now, &[candidate])
            .unwrap()
            .unwrap();
        tracker
            .finish(claim.unit.id, claim.attempt, "it landed", now)
            .unwrap();
    }

    fn goal(&self, number: u64) -> Value {
        let shown: Value = serde_json::from_str(&self.says(&["goals", "list", "--json"])).unwrap();
        let goals = shown["goals"].as_array().unwrap();
        let found = goals.iter().find(|goal| goal["number"] == json!(number));
        found.unwrap().clone()
    }

    fn view(&self, number: u64) -> String {
        self.goal(number)["view"].as_str().unwrap().to_owned()
    }

    fn events(&self, goal: i64) -> Vec<String> {
        let history = self.store().transitions("owner_view", goal).unwrap();
        history.into_iter().map(|moved| moved.event).collect()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let ran = self.runs(args);
        assert!(!ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stderr).unwrap()
    }
}

#[test]
fn a_correction_is_kept_on_a_goal_without_units_and_outlives_the_log() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    checkout.says(&[
        "goals",
        "correct",
        "4",
        "--misunderstood",
        "Dust is not the point",
        "--wanted",
        "Fewer files",
        "--issue",
        "3",
    ]);
    checkout.says(&["goals", "correct", "4", "--misunderstood", "Nor is mud"]);
    std::fs::remove_file(wf::log_path(&checkout.at().join("state"))).unwrap();

    let goal = checkout.goal(4);
    assert_eq!(goal["issues"][0]["units"], json!([]));
    assert_eq!(goal["view"], json!("corrected"));
    let corrections = goal["corrections"].as_array().unwrap();
    assert_eq!(corrections.len(), 2, "{goal}");
    assert_eq!(
        corrections[0]["misunderstood"],
        json!("Dust is not the point")
    );
    assert_eq!(corrections[0]["wanted"], json!("Fewer files"));
    assert_eq!(corrections[0]["issue"], json!(3));
    assert_eq!(corrections[1]["misunderstood"], json!("Nor is mud"));
    assert_eq!(corrections[1]["wanted"], Value::Null);
    assert_eq!(checkout.view(1), "not_seen");

    let words = checkout.says(&["goals", "list"]);
    for said in [
        "The owner's view: corrected",
        "Dust is not the point",
        "Fewer files",
        "Nor is mud",
    ] {
        assert!(words.contains(said), "{said:?}: {words}");
    }
}

#[test]
fn a_correction_reaches_a_second_goal_only_when_told_to_and_closes_on_each_when_it_is_seen() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let corrects = ["goals", "correct", "1", "--misunderstood", "Not Fridays"];
    for (also, says) in [("1", "--also names #1"), ("2", "Release on Fridays (#1)")] {
        let refused = checkout.refuses(&[&corrects[..], &["--also", also]].concat());
        assert!(refused.contains(says), "{refused}");
        assert!(checkout.events(1).is_empty());
    }
    let said = checkout.says(&[&corrects[..], &["--also", "4"]].concat());
    assert!(said.contains("extended to goal #4"), "{said}");
    let from = |goal: u64| checkout.goal(goal)["corrections"][0]["extended_from"].clone();
    assert_eq!((from(1), from(4)), (Value::Null, json!(1)));
    let words = checkout.says(&["goals", "list"]);
    assert_eq!(words.matches("extended from goal #1").count(), 1, "{words}");

    checkout.says(&["goals", "seen", "1"]);
    assert_eq!(checkout.goal(1)["corrections"], json!([]));
    assert_eq!(from(4), json!(1));
    checkout.says(&["goals", "seen", "4"]);
    assert_eq!(checkout.goal(4)["corrections"], json!([]));
}

#[test]
fn an_issue_landing_after_the_goal_was_seen_makes_it_not_seen_again() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    checkout.lands(3);
    checkout.says(&["goals", "seen", "1", "4"]);
    assert_eq!(
        (checkout.view(1), checkout.view(4)),
        ("seen".into(), "seen".into())
    );
    checkout.says(&["schedule", "run", "goals"]);
    assert_eq!(checkout.events(1), ["see"], "What landed before was seen");

    checkout.lands(2);
    assert_eq!(
        (checkout.view(1), checkout.view(4)),
        ("not_seen".into(), "seen".into())
    );
    assert_eq!(checkout.events(1), ["see"], "Listing records nothing");
    checkout.says(&["schedule", "run", "goals"]);
    checkout.says(&["schedule", "run", "goals"]);
    assert_eq!(checkout.events(1), ["see", "change"]);
    assert_eq!(checkout.events(4), ["see"]);
    assert_eq!(checkout.view(1), "not_seen");
}

#[test]
fn a_correction_stays_open_through_a_landing_until_the_goal_is_seen() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    checkout.says(&["goals", "correct", "1", "--misunderstood", "Not Fridays"]);
    checkout.lands(2);
    let goal = checkout.goal(1);
    assert_eq!(goal["view"], json!("not_seen"));
    assert_eq!(
        goal["corrections"][0]["misunderstood"],
        json!("Not Fridays")
    );

    let said = checkout.says(&["goals", "seen", "1"]);
    assert!(said.contains("closed 1 correction"), "{said}");
    assert_eq!(checkout.events(1), ["correct", "change", "see"]);
    let goal = checkout.goal(1);
    assert_eq!(
        (&goal["view"], &goal["corrections"]),
        (&json!("seen"), &json!([]))
    );

    checkout.says(&["goals", "correct", "1", "--misunderstood", "Not Mondays"]);
    checkout.says(&["goals", "seen", "1"]);
    checkout.says(&["goals", "seen", "1"]);
    assert_eq!(
        checkout.events(1),
        ["correct", "change", "see", "correct", "see"]
    );
    assert_eq!(checkout.goal(1)["corrections"], json!([]));
}

#[test]
fn a_number_that_is_no_goal_or_a_blank_text_records_nothing() {
    let checkout = Checkout::new();
    let unread = checkout.refuses(&["goals", "seen", "1"]);
    assert!(unread.contains("goals refresh"), "{unread}");
    checkout.says(&["goals", "refresh"]);
    let child = checkout.refuses(&["goals", "seen", "1", "2"]);
    assert!(child.contains("Release on Fridays (#1)"), "{child}");
    let unknown = checkout.refuses(&["goals", "correct", "9", "--misunderstood", "It"]);
    assert!(unknown.contains("goals refresh"), "{unknown}");
    let blank = checkout.refuses(&["goals", "correct", "1", "--misunderstood", " "]);
    assert!(blank.contains("--misunderstood"), "{blank}");
    let blank = checkout.refuses(&[
        "goals",
        "correct",
        "1",
        "--misunderstood",
        "It",
        "--wanted",
        "",
    ]);
    assert!(blank.contains("--wanted"), "{blank}");
    assert!(checkout.events(1).is_empty());
}

#[test]
fn a_mistake_no_correction_has_named_is_refused_with_the_names_in_use_unless_it_is_new() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let naming = |goal, name, more: &[&'static str]| {
        let args = [
            "goals",
            "correct",
            goal,
            "--misunderstood",
            "It",
            "--mistake",
            name,
        ];
        [&args[..], more].concat()
    };
    let first = checkout.refuses(&naming("1", "scope-narrowed", &[]));
    assert!(first.contains("no name is in use"), "{first}");
    let unfit = checkout.refuses(&naming("1", "Scope narrowed", &["--new-mistake"]));
    assert!(unfit.contains("such as scope-narrowed"), "{unfit}");
    checkout.says(&naming("1", "scope-narrowed", &["--new-mistake"]));
    checkout.says(&naming("1", "wrong-reader", &["--new-mistake"]));

    let refused = checkout.refuses(&naming("4", "scope-narowed", &[]));
    for said in ["(scope-narrowed, wrong-reader)", "--new-mistake"] {
        assert!(refused.contains(said), "{said:?}: {refused}");
    }
    assert!(checkout.events(4).is_empty());

    let said = checkout.says(&naming("4", "scope-narrowed", &[]));
    assert!(said.contains("mistake: scope-narrowed"), "{said}");
    assert_eq!(
        checkout.goal(4)["corrections"][0]["mistake"],
        json!("scope-narrowed")
    );
    let shown: Value =
        serde_json::from_str(&checkout.says(&["goals", "measures", "--json"])).unwrap();
    assert_eq!(
        shown["measures"][4]["repeated"],
        json!([{"mistake": "scope-narrowed", "goals": [1, 4]}])
    );
}

#[test]
fn goals_group_issues_by_parent_and_carry_the_work_on_each() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let bin = checkout.at().join("bin");
    let calls = std::fs::read_to_string(bin.join("calls")).unwrap();
    assert_eq!(calls.matches("issue list").count(), 1, "{calls}");
    let asked = std::fs::read_to_string(bin.join("asked")).unwrap();
    assert!(
        asked.contains("--repo o/r --state all"),
        "List closed issues too, or landed work leaves its goal: {asked}"
    );
    let unit = checkout.lands_on_the_second_attempt(2);
    std::fs::remove_file(bin.join("gh")).unwrap();

    let shown: Value = serde_json::from_str(&checkout.says(&["goals", "list", "--json"])).unwrap();
    assert_eq!(shown["complete"], json!(true));
    let bare = |number: u64, title: &str| json!({"number": number, "url": url(number), "title": title, "state": "open", "units": []});
    assert_eq!(
        shown["goals"],
        json!([
            {
                "number": 1,
                "url": url(1),
                "title": "Release on Fridays",
                "reason": "Users wait too long.",
                "view": "not_seen",
                "corrections": [],
                "issues": [
                    bare(1, "Release on Fridays"),
                    {
                        "number": 2,
                        "url": url(2),
                        "title": "Sign the archive",
                        "state": "closed",
                        "units": [{
                            "unit": unit,
                            "state": "claimed",
                            "attempts": 2,
                            "pull_request": {"number": 12, "url": "https://github.com/o/r/pull/12"},
                            "landed_commit": "abc123"
                        }]
                    },
                    bare(3, "Tidy up"),
                ]
            },
            {
                "number": 4,
                "url": url(4),
                "title": "Tidy up",
                "reason": "Dust gathers.",
                "view": "not_seen",
                "corrections": [],
                "issues": [bare(4, "Tidy up")]
            }
        ])
    );

    let words = checkout.says(&["goals", "list"]);
    for line in [
        "Release on Fridays (#1)",
        "  Users wait too long.",
        &format!(
            "  - Sign the archive (#2): closed, unit {unit} (claimed), 2 attempts, pull request #12, landed as abc123"
        ),
        "  - Tidy up (#3): open, no unit",
        "Tidy up (#4)",
    ] {
        assert!(words.lines().any(|said| said == line), "{line:?}: {words}");
    }
}

#[test]
fn a_list_never_read_names_the_refresh_and_the_schedule_reads_it() {
    let checkout = Checkout::new();
    let unread = checkout.runs(&["goals", "list"]);
    assert!(!unread.status.success(), "{unread:?}");
    let why = String::from_utf8(unread.stderr).unwrap();
    assert!(
        why.contains("never read") && why.contains("goals refresh"),
        "{why}"
    );
    checkout.says(&["schedule", "run", "goals"]);
    let words = checkout.says(&["goals", "list"]);
    assert!(words.contains("Release on Fridays (#1)"), "{words}");
}

#[test]
fn measures_carry_the_same_counts_in_words_and_json_and_take_a_time_or_a_length() {
    let checkout = Checkout::new();
    let unread = checkout.refuses(&["goals", "measures"]);
    assert!(unread.contains("goals refresh"), "{unread}");
    checkout.says(&["goals", "refresh"]);
    let unit = checkout.lands_on_the_second_attempt(4);
    let mut store = checkout.store();
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    Tracker::new(&mut store)
        .finish(wf::UnitId(unit), 2, "it landed", now)
        .unwrap();
    let unseen = checkout.says(&["goals", "measures"]);
    assert_eq!(unseen.matches(": unknown, with no ").count(), 5, "{unseen}");
    checkout.says(&["goals", "seen", "4"]);

    let verified = |args: &[&str]| -> Value {
        let args = [&["goals", "measures", "--json"][..], args].concat();
        let shown: Value = serde_json::from_str(&checkout.says(&args)).unwrap();
        let first = &shown["measures"][0];
        json!([first["counted"], first["over"]])
    };
    assert_eq!(verified(&[]), json!([1, 1]));
    let words = checkout.says(&["goals", "measures"]);
    assert!(words.contains("correction: 1 of 1 "), "{words}");
    for (since, counts) in [
        ("2027-01-01T00:00", json!([1, 1])),
        ("2027-01-15T08:00:01Z", json!([null, 0])),
    ] {
        assert_eq!(verified(&["--since", since]), counts, "{since}");
    }
    checkout.says(&["goals", "measures", "--since", "7d"]);
    let refused = checkout.refuses(&["goals", "measures", "--since", "lately"]);
    assert!(refused.contains("2026-12-10T07:30"), "{refused}");
}

#[test]
fn measures_count_the_gates_the_harness_runs_and_read_the_same_without_the_log() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let unit = checkout.lands_on_the_second_attempt(4);
    let store = checkout.store();
    let sql = store.sql().unwrap();
    for (seq, kind, input, result) in [
        (
            2,
            "check",
            json!({"name": "xtask_check", "commit": "a"}),
            json!({"check": "xtask_check", "verdict": "pass"}),
        ),
        (
            3,
            "review",
            json!({"commit": "a"}),
            json!({"reviewed": "fix", "findings": "It misses a case"}),
        ),
    ] {
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 2, ?2, ?3, ?4, 0)",
            rusqlite::params![unit, seq, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE id = ?1",
            rusqlite::params![sql.last_insert_rowid(), result.to_string()],
        )
        .unwrap();
    }
    let measured = || -> Value {
        let shown = checkout.says(&["goals", "measures", "--json"]);
        serde_json::from_str::<Value>(&shown).unwrap()["measures"].clone()
    };
    let with_the_log = measured();
    let judged = &with_the_log[2];
    assert_eq!(
        json!([judged["counted"], judged["over"], judged["recent"]]),
        json!([1, 1, [{"title": "Sign the archive", "unit": unit}]])
    );
    let log = checkout.at().join("state/log.db");
    assert!(log.is_file(), "no log at {}", log.display());
    std::fs::remove_file(&log).unwrap();
    for beside in ["log.db-wal", "log.db-shm"] {
        let _ = std::fs::remove_file(checkout.at().join("state").join(beside));
    }
    assert_eq!(measured(), with_the_log);
}
