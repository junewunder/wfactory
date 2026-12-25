#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::{World, answers, git, succeeds};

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
        succeeds(red_tip.wf("compare", &["tracker", "add", "gated", "--kind", "issue"]));
        red_tip
    }

    fn wf(&self, red_base: &str, args: &[&str]) -> std::process::Command {
        let mut command = self.world.usual(args);
        command.env("WFACTORY_RED_BASE", red_base);
        command
    }

    fn gate_fails_at_the_tip(&self) {
        self.gate_names(0, &[FAILED]);
    }

    fn gate_names(&self, seq: u32, failures: &[&str]) {
        let failed = json!({"verdict": "fail", "exit": 1, "why": "exit 1", "failures": failures});
        self.gate_ran(seq, &self.tip, failed);
    }

    fn gate_passes_at(&self, seq: u32, commit: &str) {
        self.gate_ran(seq, commit, json!({"verdict": "pass", "exit": 0}));
    }

    fn gate_ran(&self, seq: u32, commit: &str, mut result: Value) {
        let input = json!({
            "name": "xtask_check", "command": ["cargo", "xtask", "check"], "commit": commit,
        });
        let tree = format!("{commit}^{{tree}}");
        result["check"] = json!("xtask_check");
        result["tree"] = json!(git(&self.world.repo(), &["rev-parse", &tree]));
        let ended_at = 5 + seq;
        rusqlite::Connection::open(self.world.repo().with_file_name("state").join("state.db"))
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, {seq}, 'check', '{input}', 0);
                 UPDATE effect SET result = '{result}', ended_at = {ended_at} WHERE seq = {seq};"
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

fn lists_two_ready_issues(red_tip: &RedTip) {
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
}

#[expect(
    clippy::disallowed_methods,
    reason = "the factory under test reads the real clock"
)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn has_an_idle_lane(red_tip: &RedTip) {
    let state = red_tip.world.at("state");
    let mut store =
        store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::from_u128(1)).unwrap();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut store).up(&up, now()).unwrap().run;
    let tag = lane::MemberTag {
        run: run.id,
        seat: 1,
        start: 1,
    };
    let lane = jobs::Request {
        merge_check: false,
        command: vec!["toy".into(), "lane".into()],
        dir: state.clone(),
        env: std::collections::BTreeMap::new(),
        output_dir: state.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(10),
        time_limit: None,
        tag: Some(tag.to_string()),
        sandbox: None,
    };
    jobs::Jobs::new(&mut store, &test_services::Scripted::new())
        .launch(&lane, "keeper", now())
        .unwrap();
    red_tip.world.installs("systemctl", "exit 1");
}

fn the_hold_began_an_hour_ago(red_tip: &RedTip) -> String {
    let path = red_tip.world.at("state").join("factory-holds.json");
    let mut holds: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let since = (now() - jiff::SignedDuration::from_hours(1)).to_string();
    holds[0]["since"] = json!(since);
    std::fs::write(path, holds.to_string()).unwrap();
    since
}

fn hold_fault(red_tip: &RedTip) -> Option<Value> {
    succeeds(red_tip.wf("compare", &["schedule", "run", "issue-needs"]));
    let shown = answers(red_tip.wf("compare", &["--json", "status"]));
    assert_eq!(shown["lanes"][0]["running"], true, "{shown:#}");
    let faults = shown["faults"].as_array().unwrap();
    faults
        .iter()
        .find(|fault| fault["key"] == "factory_hold")
        .cloned()
}

#[test]
fn a_red_tip_that_idles_a_lane_stays_a_fault_past_a_pass_elsewhere_until_it_moves_or_passes() {
    let red_tip = RedTip::new();
    succeeds(red_tip.wf("compare", &["tracker", "drop", "1"]));
    red_tip.gate_fails_at_the_tip();
    lists_two_ready_issues(&red_tip);
    has_an_idle_lane(&red_tip);
    let repo = red_tip.world.repo();
    std::fs::write(repo.join("more.txt"), "more").unwrap();
    git(&repo, &["add", "more.txt"]);
    let tree = git(&repo, &["write-tree"]);
    let candidate = git(&repo, &["commit-tree", "-m", "work", "-p", TIP, &tree]);
    red_tip.gate_passes_at(1, &candidate);

    assert_eq!(hold_fault(&red_tip), None, "the hold has only begun");
    let since = the_hold_began_an_hour_ago(&red_tip);
    let fault = hold_fault(&red_tip).unwrap();
    assert_eq!(fault["since"], json!(since), "a later look keeps its start");
    let reason = fault["reason"].as_str().unwrap();
    for said in [
        red_tip.tip.as_str(),
        FAILED,
        "This ends once main moves or xtask_check passes at that commit",
    ] {
        assert!(reason.contains(said), "{reason}");
    }

    git(&repo, &["update-ref", TIP, &candidate]);
    assert_eq!(hold_fault(&red_tip), None, "the tip moved");

    git(&repo, &["update-ref", TIP, &red_tip.tip]);
    assert_eq!(hold_fault(&red_tip), None, "it is a new hold");
    the_hold_began_an_hour_ago(&red_tip);
    assert!(hold_fault(&red_tip).is_some());
    red_tip.gate_passes_at(2, &red_tip.tip);
    assert_eq!(hold_fault(&red_tip), None, "the gate passed at the tip");
}

#[test]
fn a_gate_that_fails_again_at_the_red_tip_in_other_words_keeps_the_fault_and_its_start() {
    let red_tip = RedTip::new();
    succeeds(red_tip.wf("compare", &["tracker", "drop", "1"]));
    red_tip.gate_fails_at_the_tip();
    lists_two_ready_issues(&red_tip);
    has_an_idle_lane(&red_tip);
    assert_eq!(hold_fault(&red_tip), None, "the hold has only begun");
    let since = the_hold_began_an_hour_ago(&red_tip);
    for (seq, failures, said) in [
        (1, &["tests/t.rs: parts"][..], "tests/t.rs: parts"),
        (2, &[], "no failed test is named"),
    ] {
        red_tip.gate_names(seq, failures);
        let fault = hold_fault(&red_tip).unwrap();
        assert_eq!(fault["since"], json!(since), "the tip has not moved");
        let reason = fault["reason"].as_str().unwrap();
        assert!(reason.contains(said), "{reason}");
    }
}

#[test]
fn status_shows_each_listed_issue_held_with_the_red_commit_and_its_failed_test() {
    let red_tip = RedTip::new();
    red_tip.gate_fails_at_the_tip();
    lists_two_ready_issues(&red_tip);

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
