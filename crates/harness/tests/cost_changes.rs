#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

struct Checkout {
    dir: tempfile::TempDir,
    now: Timestamp,
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts --since back from its own clock, so the test dates its fixtures by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            now: now(),
        };
        for folder in ["repo", "bin", "config"] {
            std::fs::create_dir(checkout.at(folder)).unwrap();
        }
        let root = checkout.root();
        git(&root, &["init", "-q", "-b", "main"]);
        git(
            &root,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        checkout.commits(400, "Seed");
        checkout.github_has(&[]);
        checkout
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn ago(&self, hours: i64) -> Timestamp {
        self.now
            .checked_sub(SignedDuration::from_hours(hours))
            .unwrap()
    }

    fn gh(&self, script: &str) {
        os::write_program(self.at("bin/gh"), format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    fn github_has(&self, pulls: &[Value]) {
        let page = json!({"data": {"repository": {"nameWithOwner": "o/r", "pullRequests": {
            "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": pulls,
        }}}});
        std::fs::write(self.at("page"), page.to_string()).unwrap();
        self.gh(&format!("exec cat '{}'", self.at("page").display()));
    }

    fn commits(&self, hours: i64, subject: &str) -> String {
        let root = self.root();
        std::fs::write(root.join(format!("{subject}.txt")), subject).unwrap();
        git(&root, &["add", "--all"]);
        let at = self.ago(hours).to_string();
        let mut commit = Command::new("git");
        commit
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false", "commit", "-q", "-m", subject])
            .env("GIT_AUTHOR_DATE", &at)
            .env("GIT_COMMITTER_DATE", &at)
            .current_dir(&root);
        succeeds(commit);
        git(&root, &["update-ref", "refs/remotes/origin/main", "main"]);
        git(&root, &["rev-parse", "HEAD"])
    }

    fn merges(&self, number: u64, hours: i64) -> Value {
        let commit = self.commits(hours, &format!("Change {number}"));
        json!({
            "number": number, "updatedAt": self.now, "mergedAt": self.ago(hours),
            "headRefName": format!("change-{number}"),
            "headRepository": {"nameWithOwner": "o/r"},
            "mergeCommit": {"oid": commit},
            "commits": {"nodes": [{"commit": {
                "oid": commit, "authoredDate": self.ago(hours), "message": "Work",
            }}]},
        })
    }

    fn projects(&self) -> PathBuf {
        self.at("config")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn has_a_session(&self, session: &str, replies: &[Value]) {
        let folder = self.projects();
        std::fs::create_dir_all(&folder).unwrap();
        let lines = replies.iter().flat_map(|reply| {
            let result = json!({
                "type": "user", "timestamp": reply["timestamp"], "gitBranch": reply["gitBranch"],
                "message": {"content": [{
                    "type": "tool_result", "tool_use_id": reply["message"]["id"],
                    "is_error": false, "content": "done",
                }]},
            });
            let mut lines = [reply.clone(), result];
            if let Some(from) = reply.get("forkedFrom") {
                lines[1]["forkedFrom"] = from.clone();
            }
            lines
        });
        let text: String = lines
            .enumerate()
            .map(|(nth, mut line)| {
                line["uuid"] = json!(format!("line-{nth}"));
                line["sessionId"] = json!(session);
                line["cwd"] = json!(self.root());
                format!("{line}\n")
            })
            .collect();
        std::fs::write(folder.join(format!("{session}.jsonl")), text).unwrap();
    }

    fn calls(&self, (id, minutes): (&str, i64), branch: &str, call: &Value, used: u64) -> Value {
        let at = self.now.checked_sub(SignedDuration::from_mins(minutes));
        json!({
            "type": "assistant", "timestamp": at.unwrap(), "gitBranch": branch,
            "message": {
                "id": id, "model": "a-model", "stop_reason": "tool_use",
                "content": [{"type": "tool_use", "id": id, "name": call["name"], "input": call["input"]}],
                "usage": {
                    "input_tokens": used, "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 10 * used, "output_tokens": 0,
                },
            },
        })
    }

    fn edits(&self, reply: (&str, i64), branch: &str, used: u64) -> Value {
        let file = self.root().join("worked-on.txt");
        let edit = json!({"name": "Edit", "input": {"file_path": file}});
        self.calls(reply, branch, &edit, used)
    }

    fn reads(&self, reply: (&str, i64), used: u64) -> Value {
        let file = self.root().join("worked-on.txt");
        let read = json!({"name": "Read", "input": {"file_path": file}});
        self.calls(reply, "main", &read, used)
    }

    fn ran_in_a_lane(&self, session: &str, (unit, hours): (i64, i64)) {
        let state = self.root().join(".wf");
        support::make_an_empty_state(&state);
        let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
            panic!("{error}")
        })
        .unwrap();
        test_log::captured_by(layer, || {
            tracing::info!(
                name: "session.ended",
                unit, attempt = 1, effect = unit, job = unit, session, hours,
                "session.ended"
            );
        });
        drop(guard);
    }

    fn asks(&self, of: &str, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        let path = std::env::var("PATH").unwrap();
        command
            .arg(of)
            .args(args)
            .current_dir(self.root())
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("WF_GITHUB_FILE", self.at("github.json"))
            .env("CODEX_HOME", self.at("codex"))
            .env(lane::CONFIG_DIR_VAR, self.at("config"));
        command
    }

    fn cost(&self, args: &[&str]) -> Command {
        self.asks("cost", &[&["changes"], args].concat())
    }

    fn shown(&self, args: &[&str]) -> Value {
        answers(self.cost(&[args, &["--json"]].concat()))
    }

    fn human(&self, args: &[&str]) -> String {
        String::from_utf8(succeeds(self.cost(args)).stdout).unwrap()
    }
}

fn copied_by_a_fork(reply: &Value) -> Value {
    let mut copy = reply.clone();
    copy["forkedFrom"] = json!({"sessionId": "its-maker", "messageUuid": "line-0"});
    copy
}

type Copies = fn(&Value) -> Value;

const WAYS_TO_COPY: [(&str, Copies); 2] = [
    ("into a fork", copied_by_a_fork),
    ("into a new file, unmarked", Value::clone),
];

fn hours(hours: i64) -> i64 {
    hours * 60
}

fn change(shown: &Value, number: u64) -> &Value {
    let changes = shown["changes"].as_array().unwrap();
    let found = changes
        .iter()
        .find(|change| change["pull_request"] == number);
    found.unwrap_or_else(|| panic!("{shown:#}"))
}

fn sessions_of(shown: &Value, number: u64) -> Vec<&str> {
    let mut sessions: Vec<&str> = change(shown, number)["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["session"].as_str().unwrap())
        .collect();
    sessions.sort_unstable();
    sessions
}

#[test]
fn a_session_that_led_to_nothing_is_part_of_what_each_merged_change_cost() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20), checkout.merges(2, 10)]);
    checkout.has_a_session(
        "made-1",
        &[
            checkout.edits(("a1", hours(22)), "change-1", 100),
            checkout.edits(("a2", hours(22) - 30), "change-1", 100),
            checkout.edits(("a3", hours(20) - 30), "change-1", 100),
        ],
    );
    checkout.has_a_session(
        "made-2",
        &[checkout.edits(("b1", hours(11)), "change-2", 100)],
    );
    checkout.has_a_session(
        "abandoned",
        &[checkout.edits(("c1", hours(9)), "never-merged", 500)],
    );
    checkout.has_a_session("only-asked", &[checkout.reads(("d1", hours(8)), 60)]);
    let shown = checkout.shown(&[]);
    let per_change = &shown["per_merged_change"];
    assert_eq!(per_change["input_tokens"], (300 + 100 + 500 + 60) / 2);
    assert_eq!(per_change["tokens"], 11 * 480);
    assert_eq!(per_change["sessions"], 2.0);
    assert_eq!(per_change["bound"], "exact");
    assert_eq!(per_change["seconds_without_long_gaps"], 15 * 60);
    let first = &change(&shown, 1)["used"];
    assert_eq!(first["input_tokens"], 300);
    assert_eq!(
        first["seconds_without_long_gaps"],
        30 * 60,
        "the two hours before its last reply are a long gap"
    );
    let outcome = |name: &str| {
        let of = &shown["by_outcome"][name];
        (of["sessions"].as_u64(), of["input_tokens"].as_u64())
    };
    assert_eq!(outcome("led_to_a_change"), (Some(2), Some(400)));
    assert_eq!(outcome("edited_and_led_to_none"), (Some(1), Some(500)));
    assert_eq!(outcome("edited_nothing"), (Some(1), Some(60)));
    let human = checkout.human(&[]);
    assert!(
        human.starts_with(
            "per merged change: 2 sessions, 5,280 tokens (in 480, cached 4,800, out 0) and 15m\n"
        ),
        "{human}"
    );
    let line = |name: &str| human.lines().find(|line| line.ends_with(name)).unwrap();
    assert!(line("edited, and no merged change came of it").contains("5,500"));
    assert!(line("edited nothing").contains("660"));
}

#[test]
fn a_session_with_three_pull_requests_counts_once_and_its_split_is_an_estimate() {
    let checkout = Checkout::new();
    checkout.github_has(&[
        checkout.merges(1, 20),
        checkout.merges(2, 15),
        checkout.merges(3, 10),
    ]);
    checkout.has_a_session(
        "made-all",
        &[
            checkout.edits(("a1", hours(21)), "change-1", 50),
            checkout.edits(("a2", hours(16)), "change-2", 25),
            checkout.edits(("a3", hours(11)), "change-3", 25),
        ],
    );
    let shown = checkout.shown(&[]);
    assert_eq!(shown["spent"]["sessions"], 1);
    assert_eq!(shown["spent"]["input_tokens"], 100);
    let shares = [1, 2, 3].map(|number| {
        let change = change(&shown, number);
        assert_eq!(change["is_an_estimate"], true);
        change["used"]["input_tokens"].as_u64().unwrap()
    });
    assert_eq!(shares.iter().sum::<u64>(), 100, "{shares:?}");
    let human = checkout.human(&[]);
    assert!(
        human.contains("about 33") && human.contains("about: an estimate"),
        "{human}"
    );
}

#[test]
fn a_change_has_both_sessions_that_made_it_and_one_with_none_makes_the_figure_at_least() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20)]);
    for (session, reply) in [("began-it", "a1"), ("fixed-it", "b1")] {
        let edits = checkout.edits((reply, hours(21)), "change-1", 100);
        checkout.has_a_session(session, &[edits]);
    }
    let shown = checkout.shown(&[]);
    assert_eq!(sessions_of(&shown, 1), ["began-it", "fixed-it"]);
    assert_eq!(change(&shown, 1)["used"]["input_tokens"], 200);
    assert_eq!(change(&shown, 1)["is_an_estimate"], false);
    assert_eq!(shown["per_merged_change"]["bound"], "exact");

    checkout.github_has(&[
        json!({
            "number": 1, "updatedAt": checkout.now, "mergedAt": checkout.ago(20),
            "headRefName": "change-1", "headRepository": {"nameWithOwner": "o/r"},
            "mergeCommit": {"oid": git(&checkout.root(), &["rev-parse", "HEAD"])},
            "commits": {"nodes": []},
        }),
        checkout.merges(2, 10),
    ]);
    let shown = checkout.shown(&[]);
    assert_eq!(change(&shown, 2)["used"], Value::Null);
    assert_eq!(shown["per_merged_change"]["input_tokens"], 100);
    assert_eq!(shown["per_merged_change"]["bound"], "at_least");
    let human = checkout.human(&[]);
    assert!(
        human.starts_with("per merged change: at least 1 session, at least 1,100 tokens"),
        "{human}"
    );
}

#[test]
fn people_and_lanes_are_counted_apart_or_together_and_no_session_twice() {
    let checkout = Checkout::new();
    checkout.github_has(&[
        checkout.merges(1, 20),
        checkout.merges(2, 15),
        checkout.merges(3, 10),
    ]);
    checkout.has_a_session(
        "person",
        &[
            checkout.edits(("a1", hours(21)), "change-1", 100),
            checkout.edits(("a2", hours(21)), "change-3", 100),
        ],
    );
    checkout.has_a_session(
        "lane",
        &[
            checkout.edits(("b1", hours(16)), "change-2", 1_000),
            checkout.edits(("b2", hours(11)), "change-3", 1_000),
        ],
    );
    checkout.ran_in_a_lane("lane", (1, 11));
    let of = |by: &str| {
        let shown = checkout.shown(&["--by", by]);
        let changes = shown["changes"].as_array().unwrap().iter();
        let changes: Vec<u64> = changes
            .map(|change| change["pull_request"].as_u64().unwrap())
            .collect();
        let of_the_third = sessions_of(&shown, 3).join(" ");
        (
            changes,
            shown["spent"]["sessions"].as_u64().unwrap(),
            shown["spent"]["input_tokens"].as_u64().unwrap(),
            of_the_third,
        )
    };
    let person = String::from("person");
    assert_eq!(of("people"), (vec![3, 1], 1, 200, person));
    assert_eq!(of("lanes"), (vec![3, 2], 1, 2_000, String::from("lane")));
    let both = (vec![3, 2, 1], 2, 2_200, String::from("lane person"));
    assert_eq!(of("both"), both);
    assert_eq!(checkout.shown(&[])["by"], "both");
}

#[test]
fn a_lanes_session_whose_transcript_is_gone_makes_only_figures_with_lanes_at_least() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20)]);
    let edits = checkout.edits(("a1", hours(21)), "change-1", 100);
    checkout.has_a_session("person", &[edits]);
    checkout.ran_in_a_lane("gone", (1, 11));
    for (by, not_read, bound) in [("people", 0, "exact"), ("both", 1, "at_least")] {
        let shown = checkout.shown(&["--by", by]);
        assert_eq!(shown["sessions_not_read"], not_read, "{by}");
        assert_eq!(shown["per_merged_change"]["bound"], bound, "{by}");
    }
}

#[test]
fn with_no_merged_change_there_is_no_figure_per_change() {
    let checkout = Checkout::new();
    let edits = checkout.edits(("a1", hours(5)), "never-merged", 100);
    checkout.has_a_session("abandoned", &[edits]);
    let shown = checkout.shown(&[]);
    assert!(shown.get("per_merged_change").is_none(), "{shown:#}");
    assert_eq!(shown["spent"]["input_tokens"], 100);
    let human = checkout.human(&[]);
    assert!(
        human.starts_with("no change merged on origin/main since")
            && !human.contains("per merged change:")
            && human.contains("1,100"),
        "{human}"
    );
}

#[test]
fn a_copied_stretch_counts_once_in_tokens_and_in_time() {
    for (way, copy) in WAYS_TO_COPY {
        let checkout = Checkout::new();
        checkout.github_has(&[checkout.merges(1, 20)]);
        let made = [
            checkout.edits(("a1", hours(22)), "change-1", 100),
            checkout.edits(("a2", hours(22) - 30), "change-1", 100),
        ];
        checkout.has_a_session("made-it", &made);
        let own = [
            checkout.edits(("b1", hours(22) - 40), "change-1", 7),
            checkout.reads(("b2", hours(22) - 45), 7),
        ];
        let goes_on: Vec<Value> = made.iter().map(copy).chain(own).collect();
        checkout.has_a_session("a-later-one", &goes_on);
        let shown = checkout.shown(&[]);
        for used in [&shown["spent"], &change(&shown, 1)["used"]] {
            assert_eq!(used["sessions"], 2, "{way}");
            assert_eq!(used["input_tokens"], 214, "{way}");
            assert_eq!(used["seconds_without_long_gaps"], 35 * 60, "{way}");
        }
    }
}

#[test]
fn what_a_session_holds_only_as_a_copy_is_no_work_of_its_own() {
    for (way, copy) in WAYS_TO_COPY {
        let checkout = Checkout::new();
        checkout.github_has(&[checkout.merges(1, 20)]);
        let made = checkout.edits(("a1", hours(21)), "change-1", 100);
        let dropped = checkout.edits(("b1", hours(9)), "never-merged", 500);
        checkout.has_a_session("made-it", std::slice::from_ref(&made));
        checkout.has_a_session("dropped-it", std::slice::from_ref(&dropped));
        let asks = |reply| checkout.reads((reply, hours(8)), 7);
        checkout.has_a_session("asks-about-the-change", &[copy(&made), asks("c1")]);
        checkout.has_a_session("asks-about-the-dropped", &[copy(&dropped), asks("d1")]);
        let shown = checkout.shown(&[]);
        assert_eq!(sessions_of(&shown, 1), ["made-it"], "{way}");
        assert_eq!(change(&shown, 1)["used"]["input_tokens"], 100, "{way}");
        for (outcome, sessions, tokens) in [
            ("led_to_a_change", 1, 100),
            ("edited_and_led_to_none", 1, 500),
            ("edited_only_before_the_period", 0, 0),
            ("edited_nothing", 2, 14),
        ] {
            let of = &shown["by_outcome"][outcome];
            assert_eq!(of["sessions"], sessions, "{way}: {outcome}");
            assert_eq!(of["input_tokens"], tokens, "{way}: {outcome}");
        }
    }
}

#[test]
fn a_session_with_no_reply_of_its_own_is_not_counted_and_the_maker_stays_known() {
    for (way, copy) in WAYS_TO_COPY {
        let checkout = Checkout::new();
        checkout.github_has(&[checkout.merges(1, 20)]);
        let made = checkout.edits(("a1", hours(21)), "change-1", 100);
        checkout.has_a_session("made-it", std::slice::from_ref(&made));
        checkout.has_a_session("types-nothing", &[copy(&made)]);
        let shown = checkout.shown(&[]);
        assert_eq!(sessions_of(&shown, 1), ["made-it"], "{way}");
        assert_eq!(shown["spent"]["sessions"], 1, "{way}");
        assert_eq!(shown["per_merged_change"]["sessions"], 1.0, "{way}");
        assert_eq!(shown["per_merged_change"]["bound"], "exact", "{way}");
    }
}

#[test]
fn a_change_made_by_a_codex_session_that_tells_of_no_tokens_has_a_known_maker() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20)]);
    let file = checkout.root().join("worked-on.txt").display().to_string();
    let lines = [
        json!({"timestamp": checkout.ago(21), "type": "session_meta", "payload": {
            "id": "of-codex", "session_id": "of-codex", "cwd": checkout.root(), "source": "cli",
            "git": {"branch": "change-1"},
        }}),
        json!({"timestamp": checkout.ago(21), "type": "event_msg", "payload": {
            "type": "item_completed", "item": {
                "type": "FileChange", "id": "c1", "status": "completed",
                "changes": {file: {"type": "update"}},
            },
        }}),
    ];
    let folder = checkout.at("codex/sessions");
    std::fs::create_dir_all(&folder).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(folder.join("of-codex.jsonl"), text).unwrap();
    let shown = checkout.shown(&[]);
    assert_eq!(sessions_of(&shown, 1), ["of-codex"]);
    assert_eq!(shown["per_merged_change"]["bound"], "at_least");
}

#[test]
fn a_session_known_only_from_a_folder_not_read_now_makes_the_figure_at_least() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20)]);
    let folder = checkout.projects();
    let elsewhere = checkout.at("elsewhere");
    checkout.has_a_session("elsewhere", &[checkout.reads(("a1", hours(5)), 50)]);
    checkout.has_a_session("long-ago", &[checkout.reads(("b1", hours(300)), 50)]);
    std::fs::rename(&folder, &elsewhere).unwrap();
    let edits = checkout.edits(("c1", hours(21)), "change-1", 100);
    checkout.has_a_session("made-it", &[edits]);
    let bound = |shown: &Value| {
        let bound = shown["per_merged_change"]["bound"].as_str().unwrap();
        (
            shown["sessions_not_read"].as_u64().unwrap(),
            bound.to_owned(),
        )
    };
    let exact = (0, String::from("exact"));
    assert_eq!(bound(&checkout.shown(&[])), exact);
    let elsewhere = elsewhere.display().to_string();
    let listing = ["list", "--since", "30d", "--transcripts", &elsewhere];
    drop(succeeds(checkout.asks("facts", &listing)));
    let at_least = (1, String::from("at_least"));
    assert_eq!(bound(&checkout.shown(&[])), at_least);
    let human = checkout.human(&[]);
    assert!(human.contains("a folder not read here"), "{human}");
    let read = checkout.shown(&["--transcripts", &elsewhere]);
    assert_eq!(bound(&read), exact);
    assert_eq!(read["spent"]["input_tokens"], 150);
}

#[test]
fn a_session_that_ended_before_the_period_counts_with_its_change_and_not_in_what_was_spent() {
    let checkout = Checkout::new();
    checkout.github_has(&[checkout.merges(1, 20)]);
    let before = checkout.edits(("a1", hours(30)), "change-1", 100);
    checkout.has_a_session("made-it", &[before]);
    checkout.has_a_session(
        "went-on",
        &[
            checkout.edits(("b1", hours(40)), "main", 5),
            checkout.reads(("b2", hours(10)), 5),
        ],
    );
    let shown = checkout.shown(&["--since", "24h"]);
    let made_it = &change(&shown, 1)["sessions"][0];
    assert_eq!(made_it["ended_before_the_period"], true);
    assert_eq!(change(&shown, 1)["used"]["input_tokens"], 100);
    assert_eq!(shown["sessions_that_ended_before_the_period"], 1);
    assert_eq!(shown["spent"]["input_tokens"], 10);
    let earlier = &shown["by_outcome"]["edited_only_before_the_period"];
    assert_eq!(earlier["sessions"], 1);
}

#[test]
fn without_github_the_figure_is_not_said_to_be_the_least() {
    let checkout = Checkout::new();
    checkout.commits(20, "Greet");
    checkout.gh("echo 'gh: you are not signed in' >&2; exit 1");
    let shown = checkout.shown(&[]);
    assert_eq!(shown["per_merged_change"]["bound"], "unsure");
    let human = checkout.human(&[]);
    assert!(human.contains("GitHub could not be read"), "{human}");
}
