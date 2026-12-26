#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::{Connection, params};
use support::{answers, git, succeeds, wfactory};
use wf::{NewUnit, Timestamp, UnitId, Value, json};

const REQUEST: &str = "add a greeting";
const REDIRECTION: &str = "no, greet in the other module";
const AFTER_THE_STOP: &str = "stop rewriting the tests";
const RECORDS: &str = ".wf/follow-ups/records.jsonl";

struct Checkout {
    dir: tempfile::TempDir,
    transcripts: tempfile::TempDir,
}

impl Checkout {
    fn with_transcript(lines: &[Value]) -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            transcripts: tempfile::tempdir().unwrap(),
        };
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, checkout.at(".gitignore")).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", ".gitignore"],
            &["commit", "-q", "-m", "seed"],
        ] {
            git(checkout.dir.path(), args);
        }
        let text: String = lines
            .iter()
            .enumerate()
            .map(|(n, line)| {
                let mut line = line.clone();
                line["uuid"] = json!(format!("line-{n}"));
                line["sessionId"] = json!("a-session");
                line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
                format!("{line}\n")
            })
            .collect();
        std::fs::write(checkout.transcripts.path().join("a-session.jsonl"), text).unwrap();
        checkout
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn collect(&self) -> Value {
        let output = wfactory(self.dir.path())
            .args(["follow-ups", "collect", "--json", "--transcripts"])
            .arg(self.transcripts.path())
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn unit(&self, title: &str, key: &str) -> UnitId {
        wf::ensure_unit(
            &self.at(".wf"),
            key,
            &NewUnit {
                title,
                kind: "unit",
                ..NewUnit::default()
            },
        )
        .unwrap()
        .id()
    }

    fn event(&self, second: u32, name: &str, fields: Value) {
        let log = wf::log_path(&self.at(".wf"));
        if !log.exists() {
            drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
        }
        let at: Timestamp = format!("2026-01-01T00:00:{second:02}Z").parse().unwrap();
        Connection::open(log)
            .unwrap()
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields)
                 VALUES (?1, 'INFO', 'lane', ?2, 'fixture', ?3)",
                params![at.as_microsecond(), name, fields.to_string()],
            )
            .unwrap();
    }

    fn list(&self, unit: UnitId) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(["follow-ups", "list", "--unit", &unit.to_string()])
            .current_dir(self.dir.path());
        command
    }

    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(self.at(RECORDS))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn typed(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

fn call(command: &str) -> [Value; 2] {
    [
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash", "input": {"command": command}}
        ]}}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "content": "done"}
        ]}}),
    ]
}

fn files_under(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn two_follow_ups_are_kept_once_and_only_in_their_folder() {
    let mut lines = vec![typed(REQUEST)];
    lines.extend(call("ls"));
    lines.extend(call("cat greeting"));
    lines.push(typed(REDIRECTION));
    lines.extend(call("just test"));
    lines.push(json!({"type": "user", "message": {"content": [
        {"type": "text", "text": "[Request interrupted by user]"}
    ]}}));
    lines.push(typed(AFTER_THE_STOP));
    let checkout = Checkout::with_transcript(&lines);

    assert_eq!(checkout.collect()["added"], json!(2));
    let records = checkout.records();
    let told: Vec<Value> = records
        .iter()
        .map(|record| {
            let commands: Vec<&Value> = record["calls_before"]
                .as_array()
                .unwrap()
                .iter()
                .map(|call| &call["input"]["command"])
                .collect();
            json!([record["text"], commands, record["turn_before_interrupted"]])
        })
        .collect();
    assert_eq!(
        told,
        [
            json!([REDIRECTION, ["ls", "cat greeting"], false]),
            json!([AFTER_THE_STOP, ["ls", "cat greeting", "just test"], true]),
        ]
    );

    assert_eq!(checkout.collect()["added"], json!(0));
    assert_eq!(checkout.records(), records);

    assert_eq!(git(checkout.dir.path(), &["status", "--porcelain"]), "");
    assert!(checkout.at(".wf/log.db").is_file());
    let holding: Vec<PathBuf> = files_under(checkout.dir.path())
        .into_iter()
        .filter(|path| {
            let bytes = std::fs::read(path).unwrap();
            [REDIRECTION, AFTER_THE_STOP].iter().any(|text| {
                bytes
                    .windows(text.len())
                    .any(|window| window == text.as_bytes())
            })
        })
        .collect();
    assert_eq!(holding, [checkout.at(RECORDS)]);
}

#[test]
fn a_session_with_one_typed_message_gives_no_record() {
    let mut lines = vec![typed(REQUEST)];
    lines.extend(call("ls"));
    let checkout = Checkout::with_transcript(&lines);
    assert_eq!(checkout.collect()["added"], json!(0));
    assert!(checkout.records().is_empty());
}

#[test]
fn only_follow_ups_between_the_handoff_and_submit_belong_to_the_unit() {
    let mut lines = call("ls").to_vec();
    lines.extend([typed("before"), typed(REDIRECTION), typed("after")]);
    let checkout = Checkout::with_transcript(&lines);
    let unit = checkout.unit("Say hello", "issue:1");
    let mut step = json!({
        "holder": "claude-session-a-session", "unit": unit, "attempt": 3, "effect": 5
    });
    checkout.event(3, "session.handed", step.clone());
    assert_eq!(checkout.collect()["added"], 3);
    let mut expected = checkout.records();
    assert!(
        expected
            .iter()
            .all(|record| record.get("unit") == Some(&Value::Null))
    );
    expected[1]["unit"] = json!({"id": unit, "title": "Say hello", "key": "issue:1", "attempt": 3});

    step["session"] = json!("a-session");
    checkout.event(4, "session.ended", step);
    assert_eq!(checkout.collect()["added"], 0);
    assert_eq!(checkout.records(), expected);
}

#[test]
fn resuming_a_session_keeps_the_unit_on_follow_ups_since_the_first_handoff() {
    let mut lines = call("ls").to_vec();
    lines.push(typed("before restart"));
    lines.extend(call("pwd"));
    lines.push(typed("after restart"));
    let checkout = Checkout::with_transcript(&lines);
    let unit = checkout.unit("Say hello", "issue:1");
    let mut step = json!({
        "holder": "claude-session-a-session", "unit": unit, "attempt": 3, "effect": 5
    });
    checkout.event(1, "session.handed", step.clone());
    let mut resumed = step.clone();
    resumed["resuming"] = json!(true);
    checkout.event(3, "session.handed", resumed);
    step["session"] = json!("a-session");
    checkout.event(6, "session.ended", step);

    assert_eq!(checkout.collect()["added"], 2);
    let records = checkout.records();
    let expected = json!({"id": unit, "title": "Say hello", "key": "issue:1", "attempt": 3});
    assert_eq!(records[0]["unit"], expected);
    assert_eq!(records[1]["unit"], expected);
}

#[test]
fn the_thread_id_cannot_stand_in_for_the_claude_session_id() {
    let mut lines = call("ls").to_vec();
    lines.push(typed(REDIRECTION));
    let checkout = Checkout::with_transcript(&lines);
    let unit = checkout.unit("Say hello", "issue:1");
    let mut step = json!({
        "holder": "t3-thread-a-session", "unit": unit, "attempt": 1, "effect": 5
    });
    checkout.event(1, "session.handed", step.clone());
    step["thread"] = json!("a-session");
    step["session"] = json!("a-different-session");
    checkout.event(3, "session.ended", step);
    assert_eq!(checkout.collect()["added"], 1);
    assert_eq!(checkout.records()[0]["unit"], Value::Null);
    let shown = String::from_utf8(succeeds(checkout.list(unit)).stdout).unwrap();
    assert_eq!(shown, format!("Say hello ({unit})\n"));
}

#[test]
fn a_thread_uses_its_claude_session_and_lists_times_for_each_unit_separately() {
    let mut lines = call("ls").to_vec();
    lines.extend([
        typed(REDIRECTION),
        typed(AFTER_THE_STOP),
        typed("next"),
        typed("outside"),
    ]);
    let checkout = Checkout::with_transcript(&lines);
    let first = checkout.unit("Say hello", "issue:1");
    let second = checkout.unit("Say goodbye", "issue:2");
    for (unit, effect, from, to) in [(first, 7, 2, 4), (second, 8, 4, 5)] {
        let mut step = json!({
            "holder": "t3-thread-another-id", "unit": unit, "attempt": 2, "effect": effect
        });
        checkout.event(from, "session.handed", step.clone());
        step["thread"] = json!("another-id");
        step["session"] = json!("a-session");
        checkout.event(to, "session.ended", step);
    }
    assert_eq!(checkout.collect()["added"], 4);
    let units: Vec<_> = checkout
        .records()
        .into_iter()
        .map(|record| record["unit"].clone())
        .collect();
    let hello = json!({"id": first, "title": "Say hello", "key": "issue:1", "attempt": 2});
    let goodbye = json!({"id": second, "title": "Say goodbye", "key": "issue:2", "attempt": 2});
    assert_eq!(units, [hello.clone(), hello, goodbye, Value::Null]);
    let shown = String::from_utf8(succeeds(checkout.list(first)).stdout).unwrap();
    assert_eq!(
        shown,
        format!("Say hello ({first})\n2026-01-01T00:00:02Z\n2026-01-01T00:00:03Z\n")
    );
    let mut list = checkout.list(second);
    list.arg("--json");
    assert_eq!(
        answers(list),
        json!({
            "unit": second, "title": "Say goodbye", "times": ["2026-01-01T00:00:04Z"]
        })
    );
}

#[test]
fn collecting_from_a_checkout_reads_its_removed_worktree_and_says_what_may_belong_here() {
    let checkout = Checkout::with_transcript(&[]);
    let top = checkout.dir.path().canonicalize().unwrap();
    let config = tempfile::tempdir().unwrap();
    let gone = config.path().join("gone");
    let unmarked = config.path().join("unmarked");
    let mark = json!({"type": "worktree-state", "worktreeSession": {"originalCwd": top}});
    let write = |directory: &Path, text: &str, mark: Option<&Value>| {
        let [asked, answered] = call("ls");
        let folder = config
            .path()
            .join("projects")
            .join(lane::project_dir_name(directory));
        std::fs::create_dir_all(&folder).unwrap();
        let lines: String = [typed(REQUEST), asked, answered, typed(text)]
            .iter()
            .chain(mark)
            .enumerate()
            .map(|(n, line)| {
                let mut line = line.clone();
                line["uuid"] = json!(format!("{text}-{n}"));
                line["sessionId"] = json!(text);
                line["cwd"] = json!(directory);
                line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
                format!("{line}\n")
            })
            .collect();
        std::fs::write(folder.join("one.jsonl"), lines).unwrap();
        folder
    };
    write(&gone, REDIRECTION, Some(&mark));
    let unread = write(&unmarked, AFTER_THE_STOP, None);
    let collect = |more: &[&Path]| {
        let mut command = wfactory(&top);
        command
            .args(["follow-ups", "collect", "--json", "--checkout", "."])
            .env("CLAUDE_CONFIG_DIR", config.path())
            .current_dir(&top);
        for folder in more {
            command.arg("--transcripts").arg(folder);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let texts = || -> Vec<Value> {
        let records = checkout.records();
        records.iter().map(|kept| kept["text"].clone()).collect()
    };
    let collected = collect(&[]);
    assert_eq!(texts(), [REDIRECTION]);
    assert_eq!(
        collected["checkout"]["read"][0]["removed_and_found_by"],
        json!({"original_checkout": top})
    );
    assert_eq!(
        collected["checkout"]["may_belong_here"][0]["folder"],
        json!(unread)
    );
    assert_eq!(collect(&[&unread])["added"], 1);
    assert_eq!(texts().len(), 2);
}
