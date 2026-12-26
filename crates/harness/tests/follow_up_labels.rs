#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use support::{answers, git, succeeds, wfactory};

const TESTS_FIRST: &str = "Run the tests before you say it is done.";
const TESTS_FIRST_OTHERWISE: &str = "Test before saying done.";
const SMALL_COMMITS: &str = "Commit each step on its own.";

#[derive(Clone, Copy)]
enum By {
    Agent,
    Person,
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with_follow_ups(sessions: &[(&str, usize)]) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.transcripts()).unwrap();
        for (session, typed) in sessions {
            world.types(session, *typed);
        }
        world.collect();
        world
    }

    fn transcripts(&self) -> PathBuf {
        self.dir.path().join("transcripts")
    }

    fn types(&self, session: &str, typed: usize) {
        let call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash", "input": {"command": "just build"}}
        ]}});
        let messages = (1..=typed)
            .map(|n| json!({"type": "user", "message": {"content": format!("private words {n}")}}));
        let text: String = std::iter::once(call)
            .chain(messages)
            .enumerate()
            .map(|(n, mut line)| {
                line["uuid"] = json!(format!("{session}-{n}"));
                line["sessionId"] = json!(session);
                line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
                format!("{line}\n")
            })
            .collect();
        std::fs::write(self.transcripts().join(format!("{session}.jsonl")), text).unwrap();
    }

    fn command(&self, by: By, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        for name in wf::SET_BY_AN_AGENT_APP {
            command.env_remove(name);
        }
        if let By::Agent = by {
            command.env("CLAUDECODE", "1");
        }
        command.arg("follow-ups").args(args);
        command
    }

    fn asks(&self, by: By, args: &[&str]) -> Value {
        let mut command = self.command(by, args);
        command.arg("--json");
        answers(command)
    }

    fn refuses(&self, by: By, args: &[&str]) -> String {
        let output = self.command(by, args).output().unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn collect(&self) {
        let transcripts = self.transcripts();
        let folder = transcripts.to_str().unwrap();
        self.asks(By::Agent, &["collect", "--transcripts", folder]);
    }

    fn corrects(&self, by: By, id: &str, rule: &str) {
        self.asks(by, &["label", id, "correction", "--rule", rule]);
    }

    fn ranked(&self) -> Value {
        self.asks(By::Agent, &["rules"])["rules"].clone()
    }

    fn labels(&self) -> String {
        std::fs::read_to_string(self.dir.path().join(".wf/follow-ups/labels.jsonl"))
            .unwrap_or_default()
    }
}

fn ranked(rule: &str, sessions: usize, corrections: usize) -> Value {
    json!({"rule": rule, "sessions": sessions, "corrections": corrections})
}

fn ids(next: &Value) -> Vec<&str> {
    let shown = next["next"].as_array().unwrap();
    shown
        .iter()
        .map(|one| one["id"].as_str().unwrap())
        .collect()
}

#[test]
fn rules_are_ranked_by_sessions_and_not_by_messages() {
    let world = World::with_follow_ups(&[("one", 5), ("two", 1), ("three", 1)]);
    for n in 1..=5 {
        world.corrects(By::Agent, &format!("one-{n}"), SMALL_COMMITS);
    }
    for id in ["two-1", "three-1"] {
        world.corrects(By::Agent, id, TESTS_FIRST);
    }
    assert_eq!(
        world.ranked(),
        json!([ranked(TESTS_FIRST, 2, 2), ranked(SMALL_COMMITS, 1, 5)])
    );
}

#[test]
fn next_shows_what_has_no_label_with_its_calls_and_every_rule_so_far() {
    let world = World::with_follow_ups(&[("one", 2), ("two", 1)]);
    world.corrects(By::Agent, "one-1", TESTS_FIRST);
    let next = world.asks(By::Agent, &["next", "--count", "1"]);
    assert_eq!(ids(&next).len(), 1);
    assert_eq!(next["rules"], json!([ranked(TESTS_FIRST, 1, 1)]));
    assert_eq!(next["follow_ups"]["unlabelled"], 2);
    let every = world.asks(By::Agent, &["next"]);
    let mut shown = ids(&every);
    shown.sort_unstable();
    assert_eq!(shown, ["one-2", "two-1"]);
    let words = succeeds(world.command(By::Agent, &["next"])).stdout;
    let words = String::from_utf8(words).unwrap();
    for said in [
        TESTS_FIRST,
        "two-1",
        "just build",
        "> private words 1",
        "2 of 3 follow-ups unlabelled",
    ] {
        assert!(words.contains(said), "no {said} in: {words}");
    }
}

#[test]
fn two_spellings_are_merged_and_the_counts_follow() {
    let world = World::with_follow_ups(&[("one", 2), ("two", 1)]);
    world.corrects(By::Agent, "one-1", TESTS_FIRST);
    world.corrects(By::Agent, "one-2", TESTS_FIRST_OTHERWISE);
    world.corrects(By::Agent, "two-1", TESTS_FIRST_OTHERWISE);
    let unknown = world.refuses(By::Agent, &["merge", TESTS_FIRST, SMALL_COMMITS]);
    assert!(unknown.contains(SMALL_COMMITS), "{unknown}");
    world.asks(By::Agent, &["merge", TESTS_FIRST_OTHERWISE, TESTS_FIRST]);
    assert_eq!(world.ranked(), json!([ranked(TESTS_FIRST, 2, 3)]));
}

#[test]
fn a_label_can_be_changed_and_a_persons_wins_over_an_agents() {
    let world = World::with_follow_ups(&[("one", 1), ("two", 1)]);
    world.asks(By::Agent, &["label", "one-1", "other"]);
    world.corrects(By::Agent, "one-1", SMALL_COMMITS);
    world.corrects(By::Agent, "two-1", TESTS_FIRST_OTHERWISE);
    let to_check = world.asks(By::Person, &["next", "--to-check"]);
    assert_eq!(ids(&to_check).len(), 2);
    assert_eq!(
        to_check["next"][0]["label"],
        json!({"kind": "correction", "rule": SMALL_COMMITS})
    );

    world.corrects(By::Person, "one-1", TESTS_FIRST);
    let labels = world.labels();
    for args in [
        &["label", "one-1", "answer"][..],
        &["merge", TESTS_FIRST, TESTS_FIRST_OTHERWISE],
    ] {
        let refused = world.refuses(By::Agent, args);
        assert!(refused.contains("ask the person"), "{refused}");
    }
    assert_eq!(world.labels(), labels);
    let to_check = world.asks(By::Person, &["next", "--to-check"]);
    assert_eq!(ids(&to_check), ["two-1"]);

    world.asks(By::Agent, &["merge", TESTS_FIRST_OTHERWISE, TESTS_FIRST]);
    assert_eq!(world.ranked(), json!([ranked(TESTS_FIRST, 2, 2)]));
    world.asks(By::Person, &["label", "one-1", "new-request"]);
    assert_eq!(world.ranked(), json!([ranked(TESTS_FIRST, 1, 1)]));
}

#[test]
fn collecting_again_keeps_every_label_even_when_the_records_were_moved_away() {
    let world = World::with_follow_ups(&[("one", 2)]);
    world.corrects(By::Agent, "one-1", TESTS_FIRST);
    world.asks(By::Person, &["label", "one-2", "answer"]);
    let labels = world.labels();
    assert_eq!(labels.lines().count(), 2);
    world.types("two", 1);
    world.collect();
    assert_eq!(world.labels(), labels);
    std::fs::remove_file(world.dir.path().join(".wf/follow-ups/records.jsonl")).unwrap();
    world.collect();
    assert_eq!(world.labels(), labels);
    assert_eq!(
        world.asks(By::Agent, &["rules"])["follow_ups"],
        json!({"corrections": 1, "new_requests": 0, "answers": 1, "other": 0, "unlabelled": 1})
    );
}

#[test]
fn rules_prints_no_message_and_says_how_much_is_unlabelled() {
    let world = World::with_follow_ups(&[("one", 3)]);
    world.corrects(By::Agent, "one-1", TESTS_FIRST);
    let printed = succeeds(world.command(By::Agent, &["rules"])).stdout;
    assert_eq!(
        String::from_utf8(printed).unwrap(),
        format!(
            "1 session, 1 correction: {TESTS_FIRST}\n2 of 3 follow-ups unlabelled. Labelled so far: 1 correction, 0 new requests, 0 answers, 0 other\n"
        )
    );
}

#[test]
fn a_rule_with_a_path_or_an_address_is_refused_when_given_and_never_printed() {
    let world = World::with_follow_ups(&[("one", 1)]);
    for (rule, why) in [
        ("Never touch src/main.rs", "a path"),
        ("Write to ann@mail.example first", "an address"),
    ] {
        let refused = world.refuses(
            By::Person,
            &["label", "one-1", "correction", "--rule", rule],
        );
        assert!(refused.contains(why), "{refused}");
    }
    assert_eq!(world.labels(), "");

    world.corrects(By::Person, "one-1", TESTS_FIRST);
    let by_hand = world.labels().replace("tests", "/home/ann/tests");
    std::fs::write(
        world.dir.path().join(".wf/follow-ups/labels.jsonl"),
        by_hand,
    )
    .unwrap();
    let refused = world.refuses(By::Person, &["rules"]);
    assert!(refused.contains("line 1 of"), "{refused}");
    assert!(!refused.contains("/home/ann"), "{refused}");
}

#[test]
fn a_correction_needs_a_rule_and_nothing_else_takes_one() {
    let world = World::with_follow_ups(&[("one", 1)]);
    for args in [
        &["label", "one-1", "correction"][..],
        &["label", "one-1", "answer", "--rule", TESTS_FIRST],
    ] {
        let refused = world.refuses(By::Agent, args);
        assert!(refused.contains("--rule"), "{refused}");
    }
    let unknown = world.refuses(By::Agent, &["label", "nobody-1", "other"]);
    assert!(unknown.contains("follow-ups next"), "{unknown}");
    assert_eq!(world.labels(), "");
}

#[test]
fn forgetting_a_session_removes_its_labels() {
    let world = World::with_follow_ups(&[("one", 1), ("two", 1)]);
    for id in ["one-1", "two-1"] {
        world.corrects(By::Agent, id, TESTS_FIRST);
    }
    git(world.dir.path(), &["init", "-q", "-b", "main"]);
    let seed = ["commit", "-q", "--allow-empty", "-m", "seed"];
    git(world.dir.path(), &seed);
    let mut forget = wfactory(world.dir.path());
    forget.args(["facts", "forget", "--session", "one"]);
    succeeds(forget);
    let labels = world.labels();
    assert!(!labels.contains("one-1") && labels.contains("two-1"));
    assert_eq!(world.ranked(), json!([ranked(TESTS_FIRST, 1, 1)]));
}
