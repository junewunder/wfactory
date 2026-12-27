#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use rusqlite::params;
use serde_json::{Value, json};
use support::synthetic_case::{READY_GATE, SEALED, adds_a_synthetic_case};
use support::{World, answers, git, issue, succeeds};

const HOME: &str = "/home/somebody";
const HOLDER: &str = "lane-of-basalt";
const SESSION: &str = "5e551011-cafe";
const REPORT: &str = "Rewrote the feldspar.";
const AUTHOR: &str = "gneiss-author";
const COMMENT: &str = "Mind the obsidian.";
const BODY: &str = "Greet the reader.";
const PRIVATE: [&str; 7] = [HOME, HOLDER, SESSION, REPORT, AUTHOR, COMMENT, BODY];

const HIDDEN_FILE: &str = "tests/marble.sh";
const HIDDEN_ARGUMENT: &str = "--polish";
const HIDDEN_RESULT: &str = "marble shines";

const URL: &str = "https://github.test/o/r/issues/42";

struct Past {
    world: World,
    base: String,
    landed: String,
    bytes: usize,
}

impl Past {
    fn new(split: &str) -> Past {
        Past::gathered(split, URL)
    }

    fn gathered(split: &str, url: &str) -> Past {
        let world = World::new();
        let repo = world.repo();
        let base = git(&repo, &["rev-parse", "HEAD"]);
        fs::create_dir(repo.join("tests")).unwrap();
        fs::write(repo.join(HIDDEN_FILE), "exit 0\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "land"]);
        let landed = git(&repo, &["rev-parse", "HEAD"]);
        fs::create_dir(repo.join("cases")).unwrap();
        fs::write(
            repo.join("cases/greet.toml"),
            format!(
                "title = 'Greet the world'\nunit = 'issue:42'\ngoal = 'issue:40'\nattempt = 1\nbase = '{base}'\nlanded = '{landed}'\nsplit = '{split}'\n\n[sealed_check]\ncommand = ['sh', '{HIDDEN_FILE}', '{HIDDEN_ARGUMENT}']\nfiles = ['{HIDDEN_FILE}']\ntime_limit = '1m'\n\n[sealed_check.results]\nnames = ['{HIDDEN_RESULT}']\npassed = '^ok (.+)$'\nfailed = '^not ok (.+)$'\n"
            ),
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "cut"]);

        let mut issue = issue();
        issue["url"] = json!(url);
        issue["linkedIssuesLeftOut"] = json!(0);
        issue["comments"] = json!([
            {"url": "https://github.test/c/1", "author": AUTHOR, "body": COMMENT},
            {"url": "https://github.test/c/2", "author": AUTHOR, "body": "Thanks."},
        ]);
        let issue = issue.to_string();
        let past = Past {
            bytes: issue.len(),
            world,
            base,
            landed,
        };
        past.journals(&issue);
        past
    }

    fn journals(&self, issue: &str) {
        let mut store =
            store::Store::open(&self.world.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let new = tracker::NewUnit {
            title: "Greet the world",
            body: BODY,
            kind: "issue",
            needs: &[],
            starts_from: None,
            payload: None,
            labels: &[],
            priority: Default::default(),
        };
        let mut tracker = tracker::Tracker::new(&mut store);
        let now = Timestamp::UNIX_EPOCH;
        tracker.ensure("issue:42", &new, now).unwrap();
        tracker
            .claim(HOLDER, SignedDuration::from_mins(30), now)
            .unwrap()
            .unwrap();
        let path = format!("{HOME}/factory/.wf/work/unit-1-a1");
        let steps = [
            (
                "workspace",
                json!({}),
                json!({"path": path, "branch": "wf/unit-1", "base": self.base, "head": self.base}),
            ),
            (
                "gather",
                json!({"name": "assignment.json"}),
                json!({"gathered": "content", "content": issue}),
            ),
            (
                "session",
                json!({
                    "prompt": format!("Work only in {path}."),
                    "read_first": ["assignment.json"],
                    "may_run": [{"name": "gate", "command": [format!("{HOME}/bin/gate")]}],
                    "may_start": [
                        {"name": "build", "command": ["cargo", "build"]},
                        {"name": "test", "command": ["cargo", "test"]},
                    ],
                }),
                json!({"said": "done", "session": SESSION, "report": REPORT}),
            ),
        ];
        for (seq, (kind, input, result)) in (0_i64..).zip(&steps) {
            let conn = store.sql().unwrap();
            conn.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, ?3, 0)",
                params![seq, kind, input.to_string()],
            )
            .unwrap();
            conn.execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE seq = ?2",
                params![result.to_string(), seq],
            )
            .unwrap();
        }
    }

    fn materialized(&self, more: &[&str]) -> Value {
        let args = [
            "--json",
            "case",
            "materialize",
            "greet",
            "--use",
            "evaluation",
        ];
        answers(self.world.usual(&[&args, more].concat()))
    }

    fn loses_its_journal(&self) {
        for entry in fs::read_dir(self.world.at("state")).unwrap() {
            let path = entry.unwrap().path();
            if path.to_string_lossy().contains("state.db") {
                fs::remove_file(path).unwrap();
            }
        }
    }

    fn summary(&self, fingerprint: &Value) -> Value {
        json!({
            "title": "Greet the world",
            "id": "greet",
            "issue": URL,
            "base": self.base,
            "landed": self.landed,
            "split": "development",
            "goal": "issue:40",
            "fingerprint": fingerprint,
            "gathered": [{"name": "assignment.json", "bytes": self.bytes}],
            "comments": 2,
            "can_establish": {
                "sealed_check": {"answer": "yes", "reason": "in manifest"},
                "owner_decision": {"answer": "no", "reason": "no session asked or ended with needs"},
                "prerequisites": {"answer": "no", "reason": "complete, empty"},
            },
            "offered": {"checks": ["gate"], "jobs": ["build", "test"]},
        })
    }
}

fn exported(world: &World, id: &str) -> (String, Value) {
    let words = succeeds(world.usual(&["case", "export", id])).stdout;
    let json = answers(world.usual(&["--json", "case", "export", id]));
    (String::from_utf8(words).unwrap(), json)
}

fn refusal(world: &World, id: &str) -> String {
    let output = world.usual(&["case", "export", id]).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn leaked<'a>(text: &str, private: &[&'a str]) -> Vec<&'a str> {
    private
        .iter()
        .copied()
        .filter(|private| text.contains(private))
        .collect()
}

fn without_known_keys(record: &Value) -> Value {
    match record {
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, _)| !["path", "session", "report", "author"].contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), without_known_keys(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(all) => all.iter().map(without_known_keys).collect(),
        other => other.clone(),
    }
}

#[test]
fn a_development_summary_has_the_listed_fields_and_nothing_private() {
    let past = Past::new("development");
    let fingerprint = past.materialized(&[])["fingerprint"].clone();
    let (words, json) = exported(&past.world, "greet");
    assert_eq!(json, past.summary(&fingerprint));
    assert_eq!(
        words,
        format!(
            "# Greet the world (greet)\n\n- issue: {URL}\n- split: development\n- goal: issue:40\n- base: {}\n- landed: {}\n- fingerprint: {}\n- gathered files: assignment.json ({} bytes)\n- comments: 2\n- sealed check: yes (in manifest)\n- operator decision: no (no session asked or ended with needs)\n- prerequisites: no (complete, empty)\n- checks offered: gate\n- jobs offered: build, test\n",
            past.base,
            past.landed,
            fingerprint.as_str().unwrap(),
            past.bytes
        )
    );
    for summary in [words, json.to_string()] {
        assert!(leaked(&summary, &PRIVATE).is_empty(), "{summary}");
    }
    assert_eq!(git(&past.world.repo(), &["status", "--porcelain"]), "");
}

#[test]
fn a_copy_of_the_given_record_without_its_known_keys_leaks_the_path_in_the_prompt() {
    let past = Past::new("development");
    past.materialized(&[]);
    let given = fs::read(past.world.at("state/cases/greet/given.json")).unwrap();
    let copied = without_known_keys(&serde_json::from_slice(&given).unwrap());
    assert_eq!(leaked(&copied.to_string(), &PRIVATE), [HOME]);
}

#[test]
fn a_held_out_summary_says_only_that_there_is_a_sealed_check() {
    let past = Past::new("held-out");
    let fingerprint = past.materialized(&[])["fingerprint"].clone();
    let (words, json) = exported(&past.world, "greet");
    let mut expected = past.summary(&fingerprint);
    expected["split"] = json!("held-out");
    expected.as_object_mut().unwrap().remove("offered");
    assert_eq!(json, expected);
    assert!(words.contains("- sealed check: yes (in manifest)\n"));
    assert!(!words.contains("offered"), "{words}");
    let sealed = [HIDDEN_FILE, HIDDEN_ARGUMENT, HIDDEN_RESULT, "marble"];
    for summary in [words, json.to_string()] {
        assert!(leaked(&summary, &PRIVATE).is_empty(), "{summary}");
        assert!(leaked(&summary, &sealed).is_empty(), "{summary}");
    }
}

#[test]
fn a_carried_case_gives_the_same_summary_without_the_journal_except_the_owner_decision() {
    let past = Past::new("development");
    let fingerprint = past.materialized(&["--record"])["fingerprint"].clone();
    past.loses_its_journal();
    let mut expected = past.summary(&fingerprint);
    expected["can_establish"]["owner_decision"] =
        json!({"answer": "unknown", "reason": "journal unavailable"});
    assert_eq!(exported(&past.world, "greet").1, expected);

    let assignment = past
        .world
        .at("state/cases/greet/assignment/assignment.json");
    fs::write(assignment, "{}").unwrap();
    let said = refusal(&past.world, "greet");
    assert!(said.contains("differs in its assignment"), "{said}");
}

#[test]
fn a_case_neither_journaled_nor_recorded_is_refused() {
    let past = Past::new("development");
    past.materialized(&[]);
    past.loses_its_journal();
    let said = refusal(&past.world, "greet");
    assert!(said.contains("records no fingerprint"), "{said}");
    fs::remove_dir_all(past.world.at("state/cases")).unwrap();
    let said = refusal(&past.world, "greet");
    assert!(said.contains("it is not materialized"), "{said}");
}

#[test]
fn a_refused_held_out_case_does_not_say_why() {
    let past = Past::new("held-out");
    let manifest = past.world.repo().join("cases/greet.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let missing = text.replace("files = ['tests/marble.sh']", "files = ['tests/marble.py']");
    assert_ne!(missing, text);
    let not_a_list = text.replace("files = ['tests/marble.sh']", "files = 'tests/marble.sh'");
    for broken in [missing, not_a_list] {
        fs::write(&manifest, broken).unwrap();
        let said = refusal(&past.world, "greet");
        assert!(said.contains("greet"), "{said}");
        assert!(!said.contains("marble"), "{said}");
    }
}

#[test]
fn an_address_that_is_no_public_issue_is_left_out() {
    let hidden = format!("file://{HOME}/issues/42");
    let past = Past::gathered("development", &hidden);
    let (words, json) = exported(&past.world, "greet");
    assert_eq!(json["issue"], Value::Null);
    assert!(words.contains("- issue: unknown\n"), "{words}");
    assert!(!words.contains(HOME), "{words}");
}

#[test]
fn a_synthetic_case_has_no_issue_or_revisions() {
    let world = World::new();
    adds_a_synthetic_case(&world, "greet", READY_GATE);
    let (words, json) = exported(&world, "greet");
    assert_eq!(json["issue"], "synthetic");
    assert_eq!(json["base"], Value::Null);
    assert_eq!(json["landed"], Value::Null);
    assert_eq!(json["comments"], 0);
    assert_eq!(json["offered"], json!({"checks": null, "jobs": null}));
    let bytes = fs::metadata(
        world
            .repo()
            .join(Path::new("cases/greet/assignment/assignment.json")),
    )
    .unwrap()
    .len();
    assert_eq!(
        json["gathered"],
        json!([{"name": "assignment.json", "bytes": bytes}])
    );
    for part in [
        "- issue: synthetic\n",
        "- base: none\n",
        "- jobs offered: unknown\n",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
    for summary in [words, json.to_string()] {
        assert!(leaked(&summary, &[BODY, SEALED]).is_empty(), "{summary}");
    }
}

#[test]
fn a_marked_owner_choice_is_an_owner_decision_unless_delegated_and_its_options_are_left_out() {
    let world = World::new();
    adds_a_synthetic_case(&world, "greet", READY_GATE);
    let unmarked = exported(&world, "greet").1;
    assert_eq!(
        unmarked["can_establish"]["owner_decision"],
        json!({"answer": "unknown", "reason": "no past attempt"})
    );
    let manifest = world.repo().join("cases/greet.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    for (kind, answer) in [
        ("answered", "yes"),
        ("delegated", "no"),
        ("unresolved", "yes"),
    ] {
        let marked =
            format!("{text}\n[owner_choice]\nkind = '{kind}'\noptions = ['cobalt', 'amethyst']\n");
        fs::write(&manifest, marked).unwrap();
        let (words, json) = exported(&world, "greet");
        assert_eq!(
            json["can_establish"]["owner_decision"],
            json!({"answer": answer, "reason": format!("{kind} choice marked in manifest")})
        );
        for summary in [words, json.to_string()] {
            assert!(
                leaked(&summary, &["cobalt", "amethyst"]).is_empty(),
                "{summary}"
            );
        }
    }
}
