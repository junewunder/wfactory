#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use support::{git, wfactory};
use wf::{Value, json};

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
        let output = wfactory()
            .args(["follow-ups", "collect", "--json", "--transcripts"])
            .arg(self.transcripts.path())
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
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
