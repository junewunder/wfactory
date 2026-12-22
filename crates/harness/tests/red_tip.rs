#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::json;
use support::{World, git, succeeds};

const TIP: &str = "refs/remotes/origin/main";
const FAILED: &str = "tests/t.rs: greets";

struct RedTip {
    world: World,
    tip: String,
}

impl RedTip {
    fn new() -> RedTip {
        let world = World::new();
        let tip = git(&world.repo(), &["rev-parse", TIP]);
        let red_tip = RedTip { world, tip };
        succeeds(red_tip.wf("compare", &["tracker", "add", "gated"]));
        red_tip
    }

    fn wf(&self, red_base: &str, args: &[&str]) -> std::process::Command {
        let mut command = self.world.usual(args);
        command.env("WFACTORY_RED_BASE", red_base);
        command
    }

    fn gate_fails_at_the_tip(&self) {
        let input = json!({
            "name": "xtask_check", "command": ["cargo", "xtask", "check"], "commit": self.tip,
        });
        let result = json!({
            "check": "xtask_check", "tree": git(&self.world.repo(), &["rev-parse", &format!("{TIP}^{{tree}}")]),
            "verdict": "fail", "exit": 1, "why": "exit 1", "failures": [FAILED],
        });
        rusqlite::Connection::open(self.world.repo().with_file_name("state").join("state.db"))
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'check', '{input}', 0);
                 UPDATE effect SET result = '{result}', ended_at = 5;"
            ))
            .unwrap();
    }

    fn fetched_tip_after_a_push(&self, red_base: &str) -> String {
        let elsewhere = self.world.repo().with_file_name("elsewhere");
        if !elsewhere.exists() {
            let root = elsewhere.parent().unwrap();
            git(root, &["clone", "-q", "origin.git", "elsewhere"]);
        }
        git(&elsewhere, &["commit", "-q", "--allow-empty", "-m", "more"]);
        git(&elsewhere, &["push", "-q", "origin", "main"]);
        succeeds(self.wf(red_base, &["schedule", "run", "look-past-a-red-tip"]));
        git(&self.world.repo(), &["rev-parse", TIP])
    }
}

#[test]
fn status_shows_each_listed_issue_held_with_the_red_commit_and_its_failed_test() {
    let red_tip = RedTip::new();
    red_tip.gate_fails_at_the_tip();
    let owner = json!({"login": "keeper", "__typename": "User"});
    let record = |number: u64| {
        json!({
            "number": number, "title": format!("issue {number}"), "state": "OPEN", "body": "",
            "labels": {"nodes": [{"name": "wf-ready"}]},
            "blockedBy": {"totalCount": 0, "nodes": []},
            "author": owner, "editor": null, "lastEditedAt": null,
        })
    };
    let graph = json!({"data": {
        "viewer": owner, "repository": {"i61": record(61), "i62": record(62)},
    }});
    let listed = [61, 62].map(|number| {
        json!({
            "number": number, "title": format!("issue {number}"), "state": "OPEN", "body": "",
            "labels": [{"name": "wf-ready"}],
        })
    });
    red_tip.world.installs(
        "gh",
        &format!(
            "case \"$1\" in api) echo '{graph}' ;; *) echo '{}' ;; esac",
            json!(listed)
        ),
    );
    let github = "https://github.com/o/r.git";
    git(
        &red_tip.world.repo(),
        &["remote", "set-url", "origin", github],
    );

    succeeds(red_tip.wf("compare", &["schedule", "run", "issue-needs"]));
    let status = succeeds(red_tip.wf("compare", &["status"]));
    let status = String::from_utf8(status.stdout).unwrap();
    for number in [61, 62] {
        assert!(
            status.lines().any(|line| {
                [&format!("o/r#{number}"), &red_tip.tip, FAILED]
                    .iter()
                    .all(|named| line.contains(*named))
            }),
            "{status}"
        );
    }
}

#[test]
fn only_while_a_red_tip_holds_issues_does_the_factory_fetch_to_see_it_move() {
    let red_tip = RedTip::new();
    assert_eq!(red_tip.fetched_tip_after_a_push("compare"), red_tip.tip);
    red_tip.gate_fails_at_the_tip();
    assert_eq!(red_tip.fetched_tip_after_a_push("strict"), red_tip.tip);
    assert_ne!(red_tip.fetched_tip_after_a_push("compare"), red_tip.tip);
}
