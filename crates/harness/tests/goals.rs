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
