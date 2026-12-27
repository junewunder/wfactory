#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use rusqlite::Connection;
use store::Store;
use test_services::command_in_world;
use tracker::{
    AskedBy, FencePullRequest, NewFence, NewQuestion, Outside, PULL_REQUEST_LANDED_STEP,
    QuestionOption, Runs, StopTime, Tracker, Up,
};
use wf::{Value, json};

const FAKE_GH: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$1 $2" >> calls
case "$1 $2 $*" in
"issue list"*) echo "$*" > asked; cat issues ;;
"api graphql"*"query Writers("*) cat writers ;;
*) exec ./api-gh "$@" ;;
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
    let closed = (state == "CLOSED").then_some("2026-12-02T08:00:00Z");
    json!({"id": format!("I_{number}"), "number": number, "title": title, "body": body, "state": state, "url": url(number), "parent": parent, "createdAt": "2026-12-01T08:00:00Z", "closedAt": closed})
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
        let api = checkout.at().join("api");
        std::fs::create_dir(&api).unwrap();
        std::fs::write(api.join("approvers"), r#"["keeper"]"#).unwrap();
        test_github::install_issue_api(&bin.join("api-gh"), &api).unwrap();
        os::write_program(bin.join("gh"), FAKE_GH).unwrap();
        checkout
    }

    fn at(&self) -> &Path {
        self.dir.path()
    }

    fn runs(&self, args: &[&str]) -> Output {
        self.runs_program(env!("CARGO_BIN_EXE_wfactory"), args)
    }

    fn pastes(&self, line: &str) -> Output {
        self.runs_program("sh", &["-c", line])
    }

    fn runs_program(&self, program: &str, args: &[&str]) -> Output {
        let path = std::env::var_os("PATH").unwrap();
        let built = Path::new(env!("CARGO_BIN_EXE_wfactory")).parent().unwrap();
        let path = [self.at().join("bin"), built.to_path_buf()]
            .into_iter()
            .chain(std::env::split_paths(&path));
        command_in_world(program, self.at())
            .args(args)
            .current_dir(self.at())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("WF_STATE_DIR", self.at().join("state"))
            .env("WF_GITHUB_FILE", self.at().join("github.json"))
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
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
        "The operator's view: corrected",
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
    let bare = |number: u64, title: &str| {
        json!({
            "number": number,
            "url": url(number),
            "title": title,
            "state": "open",
            "units": [],
            "progress": {
                "state": "proposed",
                "proposed": {"issue": url(number)},
                "demonstrated": {"fact": "none"},
                "landed": {"fact": "none"},
                "active": null
            }
        })
    };
    let progress = shown["goals"][0]["issues"][1]["progress"].clone();
    assert_eq!(progress["state"], json!("unknown"), "{progress}");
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
                        }],
                        "progress": progress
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
    let measured = |args: &[&str]| -> Vec<Value> {
        let args = [&["goals", "measures", "--json"][..], args].concat();
        let shown: Value = serde_json::from_str(&checkout.says(&args)).unwrap();
        shown["measures"].as_array().unwrap().clone()
    };
    let verified = |args: &[&str]| -> Value {
        let first = &measured(args)[0];
        json!([first["counted"], first["over"]])
    };
    let unseen = checkout.says(&["goals", "measures"]);
    let over_nothing = measured(&[])
        .iter()
        .filter(|measure| measure["over"] == 0)
        .count();
    assert_eq!(
        unseen.matches(": unknown, with no ").count(),
        over_nothing,
        "{unseen}"
    );
    assert_eq!(verified(&[]), json!([null, 0]));
    checkout.says(&["goals", "seen", "4"]);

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

#[test]
fn a_report_ends_with_the_cursor_that_leaves_out_what_it_told_and_keeps_nothing() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let kept = || {
        let mut names: Vec<_> = std::fs::read_dir(checkout.at().join("state"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let words = checkout.says(&["goals", "report"]);
    let files = kept();
    let cursor = words.lines().last().unwrap().strip_prefix("cursor: ");
    let cursor = cursor.unwrap_or_else(|| panic!("no cursor at the end: {words}"));

    checkout.lands(4);
    let since = ["goals", "report", "--since", cursor];
    let told = checkout.says(&since);
    assert!(
        told.contains("Tidy up (#4)") && told.contains("1 goal did not change since "),
        "{told}"
    );
    assert!(!told.contains("Release on Fridays"), "{told}");
    assert_eq!(checkout.says(&since), told);
    let shown: Value =
        serde_json::from_str(&checkout.says(&[&since[..], &["--json"]].concat())).unwrap();
    assert_eq!(shown["unchanged"]["goals"], json!(1));
    let next = shown["cursor"].as_str().unwrap();
    assert!(told.ends_with(&format!("cursor: {next}\n")), "{told}");
    assert_eq!(kept(), files, "A report keeps nothing between readers");

    let refused = checkout.refuses(&["goals", "report", "--since", "yesterday"]);
    assert!(
        refused.contains("last line of an earlier goals report"),
        "{refused}"
    );
}

struct Delivered {
    checkout: Checkout,
    checked: String,
    built: String,
    merged: String,
    units: [i64; 3],
    build: os::Build,
}

impl Checkout {
    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.at())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, message: &str) -> String {
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn works_on(&self, number: u64) -> i64 {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let candidate = Outside::new(&wf::issue_key("o/r", number), "Work", "issue");
        let claim = Tracker::new(&mut self.store())
            .claim_outside("lane", SignedDuration::from_mins(5), now, &[candidate])
            .unwrap()
            .unwrap();
        claim.unit.id.0
    }

    fn records(&self, unit: i64, seq: i64, kind: &str, input: &Value, result: &Value) {
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, ?4, 0)",
            rusqlite::params![unit, seq, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE id = ?1",
            rusqlite::params![sql.last_insert_rowid(), result.to_string()],
        )
        .unwrap();
    }

    fn passes_the_gate(&self, unit: i64, commit: &str) {
        self.records(
            unit,
            1,
            "check",
            &json!({"name": "xtask_check", "commit": commit}),
            &json!({"check": "xtask_check", "verdict": "pass"}),
        );
    }

    fn merges(&self, unit: i64, commit: &str) {
        let merged = json!({"commit": commit});
        self.records(unit, 2, PULL_REQUEST_LANDED_STEP, &merged, &json!(commit));
    }

    fn progress(&self, goal: usize, issue: usize) -> Value {
        let shown: Value = serde_json::from_str(&self.says(&["goals", "list", "--json"])).unwrap();
        shown["goals"][goal]["issues"][issue]["progress"].clone()
    }

    fn progress_lines(&self) -> Vec<String> {
        let words = self.says(&["goals", "list"]);
        words
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .map(str::to_owned)
            .collect()
    }
}

impl Delivered {
    fn with_one_issue_in_each_state() -> Delivered {
        let checkout = Checkout::new();
        checkout.says(&["goals", "refresh"]);
        let checked = checkout.commits("checked");
        let built = checkout.commits("built");
        let merged = checkout.commits("merged");
        checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let units = [2, 3, 4].map(|number| checkout.works_on(number));
        for unit in units {
            checkout.passes_the_gate(unit, &checked);
        }
        checkout.merges(units[1], &merged);
        checkout.merges(units[2], &built);
        let delivered = Delivered {
            checkout,
            checked,
            built,
            merged,
            units,
            build: os::Build::of(b"stand-in"),
        };
        delivered.opens_a_run();
        delivered
    }

    fn opens_a_run(&self) {
        let now = Timestamp::UNIX_EPOCH;
        let mut store = self.checkout.store();
        let mut runs = Runs::new(&mut store);
        let up = Up {
            lanes: Some(1),
            ..Up::default()
        };
        let run = runs.up(&up, now).unwrap().run;
        runs.move_to_build(&run, &self.build, || now).unwrap();
        self.copy_is_built_from(&self.built);
    }

    fn copy(&self) -> std::path::PathBuf {
        let copies = self.checkout.at().join("state/run");
        copies.join(self.build.hex()).join("wfactory")
    }

    fn copy_is_built_from(&self, revision: &str) {
        let script = format!("#!/bin/sh\necho 'wfactory wfactory {revision} (store schema 7)'\n");
        os::write_program(self.copy(), script).unwrap();
    }

    fn cannot_tell(&self, landed: &Value, because: &str) {
        let progress = self.checkout.progress(0, 2);
        assert_eq!(progress["state"], json!("unknown"), "{progress}");
        assert_eq!(progress["landed"]["fact"], *landed, "{progress}");
        assert_eq!(progress["active"]["answer"], json!("cannot_tell"));
        let why = progress["active"]["why"].as_str().unwrap();
        assert!(why.contains(because), "{because:?}: {why}");
        let line = &self.checkout.progress_lines()[2];
        assert!(
            line.starts_with("Unknown: ") && line.contains(why),
            "{line}"
        );
    }
}

#[test]
fn each_issue_shows_the_furthest_state_it_reached_with_the_evidence_for_it() {
    let world = Delivered::with_one_issue_in_each_state();
    let (checked, built, merged) = (&world.checked, &world.built, &world.merged);
    let [demonstrated, landed, active] = world.units;
    let passed = |unit: i64| json!({"fact": "known", "commit": checked, "check": "xtask_check", "unit": unit});
    let on_main =
        |commit: &str| json!({"fact": "known", "commit": commit, "branch": "origin/main"});
    let none = json!({"fact": "none"});
    for (goal, issue, number, expected) in [
        (0, 0, 1, json!(["proposed", none, none, null])),
        (
            0,
            1,
            2,
            json!(["demonstrated", passed(demonstrated), none, null]),
        ),
        (
            0,
            2,
            3,
            json!(["landed", passed(landed), on_main(merged), {"answer": "not_held"}]),
        ),
        (
            1,
            0,
            4,
            json!(["active", passed(active), on_main(built), {"answer": "held"}]),
        ),
    ] {
        let shown = world.checkout.progress(goal, issue);
        assert_eq!(shown["proposed"], json!({"issue": url(number)}));
        assert_eq!(
            json!([
                shown["state"],
                shown["demonstrated"],
                shown["landed"],
                shown["active"]
            ]),
            expected
        );
    }
    assert_eq!(
        world.checkout.progress_lines(),
        [
            format!(
                "Proposed: {}; no gate pass or landing of its work is on record here",
                url(1)
            ),
            format!("Demonstrated: xtask_check passed on {checked} (unit {demonstrated})"),
            format!(
                "Landed: {merged} is on origin/main; the open run's copy does not hold it: run up from a build that does to move the run; xtask_check passed on {checked} (unit {landed})"
            ),
            format!(
                "Active: {built} is on origin/main; the open run's copy holds it; xtask_check passed on {checked} (unit {active})"
            ),
        ]
    );
}

#[test]
fn a_merged_issue_turns_active_only_when_the_run_moves_to_a_build_that_holds_it() {
    let world = Delivered::with_one_issue_in_each_state();
    assert_eq!(world.checkout.progress(0, 2)["state"], json!("landed"));
    world.copy_is_built_from(&world.merged);
    assert_eq!(world.checkout.progress(0, 2)["state"], json!("active"));
}

#[test]
fn a_landed_issue_is_unknown_with_the_reason_when_nothing_can_tell_what_the_run_holds() {
    let world = Delivered::with_one_issue_in_each_state();
    let known = json!("known");
    std::fs::remove_file(world.copy()).unwrap();
    world.cannot_tell(&known, "is gone from");
    world.copy_is_built_from(&world.built);
    let now = Timestamp::UNIX_EPOCH;
    let mut store = world.checkout.store();
    let mut runs = Runs::new(&mut store);
    let run = runs.open_run().unwrap().unwrap();
    assert!(runs.close(&run, || now).unwrap());
    drop(store);
    world.cannot_tell(&known, "no run is open");
    world.opens_a_run();
    world.checkout.records(
        world.units[1],
        3,
        PULL_REQUEST_LANDED_STEP,
        &json!({"commit": "b".repeat(40)}),
        &json!("b".repeat(40)),
    );
    world.cannot_tell(&json!("unknown"), "does not resolve to a commit");
}

#[test]
fn a_landing_the_default_branch_here_lacks_is_unknown_until_it_is_fetched() {
    let world = Delivered::with_one_issue_in_each_state();
    let main = "refs/remotes/origin/main";
    world.checkout.git(&["update-ref", main, &world.built]);
    let progress = world.checkout.progress(0, 2);
    assert_eq!(progress["state"], json!("unknown"), "{progress}");
    let why = progress["landed"]["why"].as_str().unwrap();
    assert!(
        why.contains(&world.merged) && why.contains("git fetch"),
        "{why}"
    );
}

#[test]
fn the_report_says_what_works_now_by_what_the_open_run_has() {
    let checkout = Checkout::new();
    let unread = checkout.refuses(&["goals", "report"]);
    assert!(unread.contains("goals refresh"), "{unread}");
    drop(checkout);

    let world = Delivered::with_one_issue_in_each_state();
    let report = || -> Value {
        let shown = world.checkout.says(&["goals", "report", "--json"]);
        serde_json::from_str::<Value>(&shown).unwrap()["goals"].clone()
    };
    let goals = report();
    let states =
        |goals: &Value| [0, 1].map(|goal| goals[goal]["what_you_can_do_now"][0]["state"].clone());
    assert_eq!(states(&goals), [json!("landed"), json!("active")]);
    assert_eq!(
        goals[1]["how_we_know"]["issues"],
        json!([{
            "issue": {"title": "Tidy up", "id": "#4"},
            "check": {"fact": "known", "check": "xtask_check", "commit": world.checked},
            "commit": {"fact": "known", "commit": world.built, "branch": "origin/main"},
            "pull_request": null,
            "run_has_it": true
        }])
    );
    let words = world.checkout.says(&["goals", "report"]);
    for line in [
        "Release on Fridays (#1)",
        "- Tidy up (#3): landed, the run does not have it yet",
        "- Tidy up (#4): active, the run has it",
        "- Sign the archive (#2): demonstrated, not landed, and closed on GitHub",
    ] {
        assert!(words.lines().any(|said| said == line), "{line:?}: {words}");
    }

    std::fs::remove_file(world.copy()).unwrap();
    let goals = report();
    assert_eq!(states(&goals), [Value::Null, Value::Null]);
    let unknown = &goals[1]["what_remains_uncertain"]["unknown"][0];
    assert_eq!(unknown["about"], json!({"title": "Tidy up", "id": "#4"}));
    assert_eq!(unknown["what"], json!("whether the run has it"));
    assert!(unknown["why"].as_str().unwrap().contains("is gone from"));
}

const SEEDED: &str = "quoted-from-a-transcript";

impl Checkout {
    fn seeds_what_the_report_may_not_show(&self, unit: i64) {
        let seen = json!({"commit": null, "input": SEEDED, "prompt": SEEDED});
        self.records(unit, 7, "session", &seen, &json!({"said": SEEDED}));
        self.records(
            unit,
            8,
            "review",
            &seen,
            &json!({"reviewed": "fix", "findings": SEEDED}),
        );
        let store = self.store();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO submission (effect, outcome, report, at) SELECT max(id), 'done', ?1, 0 FROM effect",
                [SEEDED],
            )
            .unwrap();
        let log = wf::log_path(&self.at().join("state"));
        drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
        let called = json!({"unit": unit, "attempt": 1, "tool": "Bash", "input": SEEDED});
        rusqlite::Connection::open(log)
            .unwrap()
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (0, 'DEBUG', 'fixture', 'session.tool', 'fixture', ?1)",
                [called.to_string()],
            )
            .unwrap();
    }

    fn sticks(&self, unit: i64, why: &str) {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        Tracker::new(&mut self.store())
            .escalate(wf::UnitId(unit), 1, why, now)
            .unwrap();
    }

    fn asks(&self, unit: i64, title: &str, changes: &str) {
        let options = ["keep", "drop"].map(|key| QuestionOption {
            key: key.to_owned(),
            label: format!("The {key} one\nsecond line"),
            changes: changes.to_owned(),
        });
        let question = NewQuestion {
            title,
            options: &options,
            detail: SEEDED,
            asked_by: Some(AskedBy {
                unit: wf::UnitId(unit),
                attempt: 1,
            }),
            ..NewQuestion::default()
        };
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        Tracker::new(&mut self.store())
            .add_question(&question, now)
            .unwrap();
    }
}

fn names_an_absolute_path(shown: &str) -> bool {
    shown
        .split(|c: char| c.is_whitespace() || "\"'`(=:".contains(c))
        .any(|word| word.starts_with('/') && !word.starts_with("//"))
}

#[test]
fn the_report_tells_what_the_experiments_on_record_in_the_checkout_found() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let tries = |name: &str, goal: &str| {
        let question = format!("Does {name} help?");
        checkout.says(&[
            "experiment",
            "new",
            "--name",
            name,
            "--question",
            &question,
            "--goal",
            goal,
        ]);
    };
    tries("a checklist", "o/r#1");
    tries("a stray", "#77");
    checkout.says(&[
        "experiment",
        "close",
        "E-001",
        "--outcome",
        "refuted",
        "--learned",
        "It slowed the release",
        "--uncertain",
        "nothing",
        "--next",
        "nothing",
    ]);
    let words = checkout.says(&["goals", "report"]);
    let refuted = "- a checklist (E-001): experiment refuted. It slowed the release";
    let known = words.split("\nHow we know\n").nth(1).unwrap();
    assert_eq!(known.lines().next(), Some(refuted), "{words}");
    assert!(
        words.contains(
            "\n--------\n\nExperiments that name no goal in the list\n- a stray (E-002): experiment open. Does a stray help?\n\n--------\n\ncursor: "
        ),
        "{words}"
    );
    let shown: Value =
        serde_json::from_str(&checkout.says(&["goals", "report", "--json"])).unwrap();
    assert_eq!(
        shown["goals"][0]["how_we_know"]["experiments"][0]["outcome"],
        json!("refuted")
    );
}

#[test]
fn no_report_digest_or_list_shows_a_transcript_or_a_path_of_the_machine() {
    let world = Delivered::with_one_issue_in_each_state();
    let checkout = &world.checkout;
    let [stuck, landed, _] = world.units;
    let state = checkout.at().join("state");
    let state = state.display();
    checkout.seeds_what_the_report_may_not_show(stuck);
    checkout.sticks(
        stuck,
        &format!(
            "The gate failed in /home/ada/hall/a.log and {state}/jobs/7.out at {state}/work/unit-{stuck}-a1/src/a.rs:3\n\
             second line in /home/ada/hall/b.log\n\
             third line in {state}/jobs/8.out"
        ),
    );
    checkout.asks(
        landed,
        "Keep /home/ada/hall/c.log?\nsecond line",
        "It moves to /home/ada/hall/e.log\nsecond line",
    );
    let main = "refs/remotes/origin/main";
    checkout.git(&["update-ref", main, &world.built]);
    std::fs::remove_file(world.copy()).unwrap();

    let outside = "[path outside the checkout]";
    let why = format!("The gate failed in {outside} and {outside} at src/a.rs:3");
    let says = |args: &[&str], all: &[&str]| {
        let shown = checkout.says(args);
        for said in all {
            assert!(shown.contains(said), "{args:?} lacks {said:?}: {shown}");
        }
        for hidden in [
            SEEDED,
            "second line",
            "third line",
            "/home/",
            &checkout.at().display().to_string(),
        ] {
            assert!(
                !shown.contains(hidden),
                "{args:?} shows {hidden:?}: {shown}"
            );
        }
        assert!(!names_an_absolute_path(&shown), "{args:?}: {shown}");
    };
    let asked = format!("Keep {outside}?");
    let unfetched = "origin/main in the checkout does not hold";
    let corrected = format!("Read {outside}");
    let wanted = format!("Write {outside}");
    let changes = format!("It moves to {outside}");
    let reported = [why.as_str(), &asked, &changes, unfetched, "is gone from"];
    says(&["goals", "report"], &reported);
    says(&["goals", "report", "--json"], &reported);
    let digested = [why.as_str(), &asked, "keep: The keep one"];
    says(&["goals", "digest"], &digested);
    says(&["goals", "digest", "--json"], &digested);

    checkout.says(&[
        "goals",
        "correct",
        "1",
        "--misunderstood",
        "Read /home/ada/hall/d.log\nsecond line",
        "--wanted",
        "Write /home/ada/hall/f.log\nsecond line",
    ]);
    let answered = [corrected.as_str(), &wanted, &why, &asked, &changes];
    says(&["goals", "report"], &answered);
    says(&["goals", "report", "--json"], &answered);
    let listed = [corrected.as_str(), &wanted, unfetched, "is gone from"];
    says(&["goals", "list"], &listed);
    says(&["goals", "list", "--json"], &listed);
}

#[test]
fn printing_the_report_moves_no_view_and_only_goals_seen_does() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    checkout.says(&["goals", "correct", "4", "--misunderstood", "Not the dust"]);
    let groups = || -> Vec<Value> {
        let shown = checkout.says(&["goals", "report", "--json"]);
        let shown: Value = serde_json::from_str(&shown).unwrap();
        let goals = shown["goals"].as_array().unwrap().iter();
        goals
            .map(|goal| {
                json!([
                    goal["what_you_asked_for"]["goal"]["id"],
                    goal["view"],
                    goal["group"]
                ])
            })
            .collect()
    };
    let before = [
        json!(["#4", "corrected", "corrected"]),
        json!(["#1", "not_seen", "not_seen"]),
    ];
    let words = checkout.says(&["goals", "report"]);
    assert_eq!(checkout.says(&["goals", "report"]), words);
    assert_eq!(groups(), before);
    assert_eq!(groups(), before);
    assert!(checkout.events(1).is_empty());
    assert_eq!(checkout.events(4), ["correct"]);

    checkout.says(&["goals", "seen", "1"]);
    assert_eq!(
        groups(),
        [
            json!(["#4", "corrected", "corrected"]),
            json!(["#1", "seen", "seen"])
        ]
    );
    let words = checkout.says(&["goals", "report"]);
    let end = "\n== Goals you have seen ==\n- Release on Fridays (#1): 0 landed, 0 of them active\n\n--------\n\ncursor: ";
    assert!(words.contains(end), "{words}");
}

#[test]
fn the_commands_the_report_prints_settle_what_waits_on_the_owner_as_they_stand() {
    let checkout = Checkout::new();
    checkout.says(&["goals", "refresh"]);
    let mut store = checkout.store();
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    let candidate = Outside::new(&wf::issue_key("o/r", 2), "Sign the archive", "issue");
    let mut tracker = Tracker::new(&mut store);
    let claim = tracker
        .claim_outside("lane", SignedDuration::from_mins(5), now, &[candidate])
        .unwrap()
        .unwrap();
    let options = ["old", "new", "none"].map(|key| QuestionOption {
        key: key.to_owned(),
        label: format!("The {key} one"),
        changes: format!("It is signed with the {key} one"),
    });
    let which_key = NewQuestion {
        title: "Which key?",
        options: &options,
        default: Some("new"),
        asked_by: Some(AskedBy {
            unit: claim.unit.id,
            attempt: claim.attempt,
        }),
        ..NewQuestion::default()
    };
    let in_words = NewQuestion {
        title: "Who holds it?",
        ..NewQuestion::default()
    };
    let which_key = tracker.add_question(&which_key, now).unwrap();
    let in_words = tracker.add_question(&in_words, now).unwrap();
    tracker
        .escalate(claim.unit.id, claim.attempt, "no key", now)
        .unwrap();
    drop(store);

    let needs = || {
        let report: Value =
            serde_json::from_str(&checkout.says(&["goals", "report", "--json"])).unwrap();
        report["needs_the_owner"].clone()
    };
    let command = |of: &Value| of["command"].as_str().unwrap().to_owned();
    let open = needs();
    let words = checkout.says(&["goals", "report"]);
    let default = &open["questions"][0]["options"][1];
    let unanswered = command(&open["questions"][1]);
    let requeue = command(&open["stuck"][0]);
    for line in [&command(default), &unanswered, &requeue] {
        assert!(words.contains(line.as_str()), "{line}: {words}");
    }

    let blank = checkout.pastes(&unanswered);
    assert!(!blank.status.success(), "{blank:?}");
    assert_eq!(needs()["questions"].as_array().unwrap().len(), 2);

    let answered = unanswered.replace("\"\"", "\"The keeper\"");
    for line in [&command(default), &answered, &requeue] {
        let ran = checkout.pastes(line);
        assert!(ran.status.success(), "{line}: {ran:?}");
    }
    let mut store = checkout.store();
    let tracker = Tracker::new(&mut store);
    for (question, says) in [(which_key.id, "answered new"), (in_words.id, "The keeper")] {
        let (question, _) = tracker
            .question(&tracker::QuestionRef::Id(question))
            .unwrap();
        let settled = question.resolution_text().unwrap();
        assert!(settled.contains(says), "{settled}");
    }
    assert_eq!(needs(), json!({"questions": [], "stuck": []}));
    let words = checkout.says(&["goals", "report"]);
    assert!(words.starts_with("Nothing needs the operator"), "{words}");
}

#[test]
fn the_command_the_digest_prints_answers_only_once_an_option_stands_in_it() {
    let checkout = Checkout::new();
    let unread = checkout.refuses(&["goals", "digest"]);
    assert!(unread.contains("goals refresh"), "{unread}");
    checkout.says(&["goals", "refresh"]);
    let options = ["old", "new"].map(|key| QuestionOption {
        key: key.to_owned(),
        label: format!("The {key} one"),
        changes: format!("It is signed with the {key} one"),
    });
    let which_key = NewQuestion {
        title: "Which key?",
        options: &options,
        ..NewQuestion::default()
    };
    let now = Timestamp::from_second(1_800_000_000).unwrap();
    Tracker::new(&mut checkout.store())
        .add_question(&which_key, now)
        .unwrap();

    let words = checkout.says(&["goals", "digest"]);
    let shown: Value =
        serde_json::from_str(&checkout.says(&["goals", "digest", "--json"])).unwrap();
    assert_eq!(shown["text"], json!(words.trim_end()));
    assert_eq!(shown["goals_left_out"], json!(0));
    let command = words.split('`').nth(1).unwrap();
    let as_it_stands = checkout.pastes(command);
    assert!(!as_it_stands.status.success(), "{as_it_stands:?}");
    assert!(checkout.says(&["goals", "digest"]).contains("Which key?"));
    let chosen = checkout.pastes(&command.replace("OPTION", "new"));
    assert!(chosen.status.success(), "{chosen:?}");
    let words = checkout.says(&["goals", "digest"]);
    assert!(words.starts_with("Nothing needs the operator"), "{words}");
}

#[test]
fn a_run_that_ends_leaves_its_summary_without_a_gh_call() {
    let checkout = Checkout::new();
    let none_yet = checkout.says(&["goals", "run-summary"]);
    assert!(none_yet.contains("No run has ended yet"), "{none_yet}");
    assert_eq!(
        checkout
            .says(&["goals", "run-summary", "--json"])
            .trim_end(),
        "null"
    );
    checkout.says(&["goals", "refresh"]);
    let built = checkout.commits("built");
    let merged = checkout.commits("merged");
    checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let at = |second| Timestamp::from_second(second).unwrap();
    let lands = |number, commit: &str, second| {
        let candidate = Outside::new(&wf::issue_key("o/r", number), "Work", "issue");
        let claim = Tracker::new(&mut checkout.store())
            .claim_outside(
                "lane",
                SignedDuration::from_mins(5),
                at(second),
                &[candidate],
            )
            .unwrap()
            .unwrap();
        checkout.merges(claim.unit.id.0, commit);
        Tracker::new(&mut checkout.store())
            .finish(claim.unit.id, 1, "it landed", at(second))
            .unwrap();
    };
    lands(4, &built, 50);
    let up = Up {
        lanes: Some(1),
        until: StopTime::At(at(200)),
        ..Up::default()
    };
    let run = Runs::new(&mut checkout.store()).up(&up, at(100)).unwrap();
    lands(2, &built, 120);
    lands(3, &merged, 130);
    let build = os::Build::of_file(Path::new(env!("CARGO_BIN_EXE_wfactory"))).unwrap();
    let copy = checkout.at().join("state/run").join(build.hex());
    let script = format!("#!/bin/sh\necho 'wfactory wfactory {built} (store schema 7)'\n");
    os::write_program(copy.join("wfactory"), script).unwrap();
    let calls = checkout.at().join("bin/calls");
    let before = std::fs::read_to_string(&calls).unwrap();

    let kept = checkout.runs(&["keep"]);
    let closed = Some(i32::from(os::LOOK_AGAIN_EXIT));
    assert_eq!(kept.status.code(), closed, "{kept:?}");

    assert_eq!(std::fs::read_to_string(&calls).unwrap(), before);
    let words = checkout.says(&["goals", "run-summary"]);
    for line in [
        "Nothing needs the operator: no question is open and no unit is stuck",
        "Landed during the run: 2",
        "- Sign the archive (#2): active, the run had it",
        "- Tidy up (#3): landed, the run did not have it",
    ] {
        assert!(words.lines().any(|said| said == line), "{line:?}: {words}");
    }
    assert!(!words.contains("(#4)"), "{words}");
    let id = run.run.id.to_string();
    let by_id = checkout.says(&["goals", "run-summary", "--run", &id, "--json"]);
    let shown: Value = serde_json::from_str(&by_id).unwrap();
    assert_eq!(shown["run"], json!(run.run.id));
    let log = Connection::open(wf::log_path(&checkout.at().join("state"))).unwrap();
    let logged: i64 = log
        .query_row(
            "SELECT count(*) FROM event WHERE name = 'goals.run_summarized'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(logged, 1);
}

const POST: [&str; 3] = ["goals", "digest", "--post"];

impl Checkout {
    fn with_comments() -> Checkout {
        let checkout = Checkout::new();
        checkout.says(&["goals", "refresh"]);
        checkout
    }

    fn held_by_gh(&self, name: &str) -> Vec<Value> {
        std::fs::read(self.at().join("api").join(name))
            .map(|held| serde_json::from_slice(&held).unwrap())
            .unwrap_or_default()
    }

    fn writes(&self) -> Vec<String> {
        self.held_by_gh("calls")
            .iter()
            .map(|call| {
                let words = call.as_array().unwrap().iter();
                words.map(|word| word.as_str().unwrap()).collect()
            })
            .filter(|call: &Vec<&str>| !call.contains(&"graphql"))
            .map(|call| {
                assert_eq!(call[..3], ["api", "--silent", "-X"], "{call:?}");
                format!("{} {}", call[3], call[4])
            })
            .collect()
    }
}

const CREATES: &str = "POST repos/o/r/issues/4/comments";

const FIRST_REPLY: &str = "https://github.test/o/r/issues/4#issuecomment-4";

impl Checkout {
    fn with_digest_replies(bodies: &[&str]) -> Checkout {
        let checkout = Checkout::with_comments();
        checkout.says(&["goals", "digest", "--to", "4"]);
        let on = "issues/4/comments";
        let digest = "<!-- wf goals digest: -->\n\nDigest";
        let mut comments = vec![
            json!([on, digest]),
            json!([on, "Before the digest"]),
            json!([on, digest]),
        ];
        comments.extend(bodies.iter().map(|body| json!([on, body])));
        comments.push(json!([
            on,
            "<!-- wf goals decisions: q:1 -->\n\nNew decision"
        ]));
        std::fs::write(
            checkout.at().join("api/comments"),
            json!(comments).to_string(),
        )
        .unwrap();
        std::fs::write(checkout.at().join("api/comments_by_others"), "[1,4]").unwrap();
        checkout
    }

    fn replies(&self) -> Value {
        serde_json::from_str(&self.says(&["goals", "replies", "--json"])).unwrap()
    }
}

#[test]
fn only_a_recorded_reply_disappears_from_the_digest_replies_and_the_report() {
    let checkout = Checkout::with_digest_replies(&["Keep the files\r\nNot this second line"]);
    checkout.says(&["goals", "digest", "--post", "--dry-run"]);
    assert_eq!(checkout.replies(), json!([]));
    checkout.says(&["schedule", "run", "goals-digest"]);
    let calls = checkout.held_by_gh("calls");
    let expected = json!([{
        "author": "another", "at": "2026-12-02T08:00:00Z",
        "first_line": "Keep the files", "url": FIRST_REPLY
    }]);
    let words = checkout.says(&["goals", "replies"]);
    for part in [
        "another",
        "2026-12-02T08:00:00Z",
        "Keep the files",
        FIRST_REPLY,
    ] {
        assert!(words.contains(part), "{words}");
    }
    assert!(!words.contains("second line"), "{words}");
    assert_eq!(checkout.says(&["goals", "replies"]), words);
    assert_eq!(checkout.replies(), expected);
    let report = checkout.says(&["goals", "report"]);
    assert!(report.starts_with("1 unrecorded reply"), "{report}");
    assert!(!report.contains("Nothing needs the operator"), "{report}");
    let shown: Value =
        serde_json::from_str(&checkout.says(&["goals", "report", "--json"])).unwrap();
    assert_eq!(shown["needs_the_owner"]["unrecorded_replies"], 1);
    assert_eq!(checkout.held_by_gh("calls"), calls);

    let correct = [
        "goals",
        "correct",
        "4",
        "--misunderstood",
        "Keep the files",
        "--reply",
        FIRST_REPLY,
    ];
    let refusal = checkout.at().join("api/refuse_write");
    std::fs::write(&refusal, "no writing").unwrap();
    checkout.refuses(&correct);
    assert_eq!(checkout.replies(), expected);
    std::fs::remove_file(refusal).unwrap();
    checkout.says(&correct);
    assert_eq!(checkout.goal(4)["corrections"][0]["reply"], FIRST_REPLY);
    assert_eq!(checkout.replies(), json!([]));
    checkout.says(&["goals", "seen", "1", "--reply", FIRST_REPLY]);
    let history = checkout.store().transitions("owner_view", 1).unwrap();
    assert_eq!(history[0].detail["reply"], FIRST_REPLY);
    checkout.says(&["goals", "seen", "4"]);
    checkout.says(&["schedule", "run", "goals-digest"]);
    assert_eq!(checkout.replies(), json!([]));
    assert!(
        checkout
            .says(&["goals", "report"])
            .starts_with("Nothing needs the operator")
    );
}

#[test]
fn replies_come_from_the_last_complete_read_of_the_configured_issue() {
    let checkout = Checkout::with_digest_replies(&["Still waiting"]);
    checkout.says(&POST);
    let replies = checkout.replies();
    assert_eq!(replies[0]["url"], FIRST_REPLY);
    std::fs::write(checkout.at().join("api/comments"), "[]").unwrap();
    std::fs::write(checkout.at().join("api/omit_last_page"), "").unwrap();
    checkout.refuses(&POST);
    assert_eq!(checkout.replies(), replies);
    checkout.says(&["goals", "digest", "--to", "1"]);
    assert_eq!(checkout.replies(), json!([]));
    checkout.refuses(&["goals", "seen", "1", "--reply", FIRST_REPLY]);
}

#[test]
fn one_reply_can_confirm_two_goals_that_were_already_seen() {
    let checkout = Checkout::with_digest_replies(&["Both look good"]);
    checkout.says(&POST);
    checkout.says(&["goals", "seen", "1", "4"]);
    checkout.says(&["goals", "seen", "1", "--reply", FIRST_REPLY]);
    assert_eq!(checkout.replies(), json!([]));
    checkout.says(&["goals", "seen", "4", "--reply", FIRST_REPLY]);
    checkout.says(&["goals", "seen", "4", "--reply", FIRST_REPLY]);
    checkout.refuses(&["goals", "replies", "--dismiss", FIRST_REPLY]);

    let transitions = [1, 4].map(|goal| {
        let history = checkout.store().transitions("owner_view", goal).unwrap();
        assert_eq!(history.len(), 1);
        history[0].id
    });
    let notes = std::fs::read(checkout.at().join("state/goals-reply-notes.json")).unwrap();
    let notes: Value = serde_json::from_slice(&notes).unwrap();
    assert_eq!(
        notes[FIRST_REPLY]["already_seen"]["transitions"],
        json!(transitions),
        "keep both existing see transitions with the reply"
    );
}

#[test]
fn seeing_and_dismissing_use_the_url_and_leave_other_replies_alone() {
    let checkout = Checkout::with_digest_replies(&["Fine", "Fine", "Fine"]);
    checkout.says(&["schedule", "run", "goals-digest"]);
    let second = "https://github.test/o/r/issues/4#issuecomment-5";
    let third = "https://github.test/o/r/issues/4#issuecomment-6";
    assert!(
        checkout
            .says(&["goals", "report"])
            .starts_with("3 unrecorded replies")
    );
    checkout.says(&["goals", "seen", "1", "--reply", FIRST_REPLY]);
    let history = checkout.store().transitions("owner_view", 1).unwrap();
    assert_eq!(history[0].detail["reply"], FIRST_REPLY);
    assert_eq!(checkout.replies()[0]["url"], second);
    checkout.says(&["goals", "seen", "1", "--reply", second]);
    assert_eq!(checkout.events(1), ["see"]);
    let left = checkout.replies();
    assert_eq!(left.as_array().unwrap().len(), 1);
    assert_eq!(left[0]["url"], third);
    let calls = checkout.held_by_gh("calls");
    checkout.refuses(&["goals", "replies", "--dismiss", "missing"]);
    checkout.says(&["goals", "replies", "--dismiss", third]);
    assert_eq!(checkout.held_by_gh("calls"), calls);
    checkout.says(&["schedule", "run", "goals-digest"]);
    assert_eq!(checkout.replies(), json!([]));
}

#[test]
fn the_digest_is_posted_where_told_and_nothing_is_asked_until_then_nor_written_by_a_dry_run() {
    let checkout = Checkout::with_comments();
    let calls = || checkout.held_by_gh("calls").len();
    checkout.says(&["schedule", "run", "goals-digest"]);
    let untold = checkout.refuses(&POST);
    assert!(untold.contains("goals digest --to ISSUE"), "{untold}");
    checkout.says(&["goals", "digest", "--to", "4", "--notify-decisions"]);
    assert_eq!(calls(), 0);

    let shown = checkout.says(&[&POST[..], &["--dry-run"]].concat());
    assert!(shown.contains("Release on Fridays (#1)"), "{shown}");
    assert_eq!((calls(), checkout.writes().len()), (1, 0));
    checkout.says(&["schedule", "run", "goals-digest"]);
    let again = checkout.says(&POST);
    assert!(again.contains("Nothing to write"), "{again}");
    assert_eq!(checkout.writes(), [CREATES]);

    checkout.says(&["goals", "digest", "--off"]);
    let before = calls();
    checkout.says(&["schedule", "run", "goals-digest"]);
    assert_eq!(calls(), before);
}

#[test]
fn a_run_that_ends_posts_the_digest_once_more() {
    let checkout = Checkout::with_comments();
    checkout.commits("built");
    checkout.says(&["goals", "digest", "--to", "4"]);
    let up = Up {
        lanes: Some(1),
        until: StopTime::At(Timestamp::from_second(200).unwrap()),
        ..Up::default()
    };
    Runs::new(&mut checkout.store())
        .up(&up, Timestamp::from_second(100).unwrap())
        .unwrap();
    let kept = checkout.runs(&["keep"]);
    let closed = Some(i32::from(os::LOOK_AGAIN_EXIT));
    assert_eq!(kept.status.code(), closed, "{kept:?}");
    assert_eq!(checkout.writes(), [CREATES]);
    let summary = checkout.says(&["goals", "run-summary"]);
    assert!(summary.starts_with("Run "), "{summary}");
}

#[test]
fn a_refused_second_post_keeps_the_first_correction_and_says_which_goal_remains() {
    let checkout = Checkout::with_digest_replies(&["Keep the files"]);
    checkout.says(&POST);
    let before = checkout.held_by_gh("comments").len();
    std::fs::write(
        checkout.at().join("api/fault"),
        r#"{"write":2,"lands":false}"#,
    )
    .unwrap();
    let refused = checkout.refuses(&[
        "goals",
        "correct",
        "4",
        "--misunderstood",
        "Keep the files",
        "--also",
        "1",
        "--reply",
        FIRST_REPLY,
    ]);
    assert!(refused.contains("Already corrected #4"), "{refused}");
    assert!(refused.contains("retry only #1"), "{refused}");
    let posted = &checkout.held_by_gh("comments")[before..];
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0][0], "issues/4/comments");
    assert_eq!(checkout.events(4), ["correct"]);
    let corrected = checkout.goal(4);
    assert_eq!(corrected["corrections"][0]["reply"], FIRST_REPLY);
    assert_eq!(checkout.replies(), json!([]));
    let id = corrected["corrections"][0]["id"].as_str().unwrap();
    assert!(posted[0][1].as_str().unwrap().contains(id));
    assert!(checkout.events(1).is_empty());
    checkout.says(&[
        "goals",
        "correct",
        "1",
        "--misunderstood",
        "Keep the files",
        "--reply",
        FIRST_REPLY,
    ]);
    assert_eq!(checkout.goal(1)["corrections"][0]["reply"], FIRST_REPLY);
    let retried = &checkout.held_by_gh("comments")[before..];
    assert_eq!(retried.len(), 2);
    assert_eq!(retried[0], posted[0]);
    assert_eq!(retried[1][0], "issues/1/comments");
}

#[test]
fn correcting_and_seeing_write_the_same_comment_and_failed_writes_leave_the_view_alone() {
    let checkout = Checkout::with_comments();
    let refusal = checkout.at().join("api/refuse_write");
    let correct = [
        "goals",
        "correct",
        "4",
        "--misunderstood",
        "Keep the files",
        "--json",
    ];
    std::fs::write(&refusal, "no writing").unwrap();
    checkout.refuses(&correct);
    assert!(checkout.events(4).is_empty());
    std::fs::remove_file(&refusal).unwrap();
    let said: Value = serde_json::from_str(&checkout.says(&correct)).unwrap();
    let posted = checkout.held_by_gh("comments");
    assert_eq!(posted[0][0], "issues/4/comments");
    assert_eq!(said["correction"]["by"], "keeper");
    let id = said["correction"]["id"].as_str().unwrap();
    assert!(posted[0][1].as_str().unwrap().contains(id));
    assert_eq!(checkout.goal(4)["corrections"][0]["id"], id);
    let see = ["goals", "seen", "4"];
    std::fs::write(&refusal, "no writing").unwrap();
    checkout.refuses(&see);
    assert_eq!(checkout.view(4), "corrected");
    std::fs::remove_file(refusal).unwrap();
    checkout.says(&see);
    let closed = checkout.held_by_gh("comments");
    assert_eq!(closed.len(), 1);
    let body = closed[0][1].as_str().unwrap();
    assert!(body.contains(id) && body.contains("closed") && body.contains("Keep the files"));
    assert_eq!(checkout.view(4), "seen");
}
