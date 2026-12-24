#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{answers, git, succeeds, wfactory};
use tracing_subscriber::layer::SubscriberExt;
use wf::{Value, json};

const OPENED: &str = "opened";
const LANES: &str = "of-a-lane";
const PROMPT: &str = "add a secret greeting";
const OUTPUT: &str = "the private output";

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, checkout.root().join(".gitignore")).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", ".gitignore"],
            &["commit", "-q", "-m", "seed"],
        ] {
            git(&checkout.root(), args);
        }
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn work_tree(&self) -> PathBuf {
        lane::work_tree(&self.state(), wf::UnitId(3), 1)
    }

    fn write_transcript(&self, folder: &Path, session: &str) {
        let folder = self
            .config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(folder));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{session}.jsonl")), transcript()).unwrap();
    }

    fn log(&self, write: impl FnOnce()) {
        std::fs::create_dir_all(self.state()).unwrap();
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), write);
        drop(guard);
    }

    fn log_the_lanes_start(&self) {
        self.log(|| {
            tracing::info!(
                name: "worker.selected",
                unit = 3, attempt = 1, job = 70, session = LANES, provider = "claude",
                "worker.selected"
            );
        });
    }

    fn log_the_lanes_session(&self) {
        self.log_the_lanes_start();
        self.log(|| {
            for (check, verdict) in [("gate", "running"), ("gate", "pass"), ("gate", "fail")] {
                tracing::info!(
                    name: "check.tried",
                    unit = 3, attempt = 1, effect = 5, check, verdict,
                    "check.tried"
                );
            }
            let call = |name: &str, input: &str| lane::ToolCall {
                name: name.to_owned(),
                input: input.to_owned(),
            };
            lane::log_session_ended(&lane::SessionEnded {
                unit: wf::UnitId(3),
                attempt: 1,
                effect: 5,
                job: jobs::JobId(70),
                workspace: &self.work_tree(),
                submit_command: &[],
                said: &lane::Said::Cant {
                    why: String::from("no greeting fits"),
                    session: serde_json::from_value(json!({"id": LANES})).unwrap(),
                },
                transcript: &lane::Transcript {
                    provider: String::from("claude"),
                    reported_model: Some(String::from("a-model")),
                    tools: vec![
                        call("Edit", r#"{"file_path": "a.txt"}"#),
                        call("Bash", "cargo xtask check"),
                    ],
                    ..lane::Transcript::default()
                },
            });
        });
    }

    fn facts(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .arg("facts")
            .args(args)
            .current_dir(self.dir.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn show(&self, session: &str) -> Value {
        answers(self.facts(&["show", session, "--json"]))
    }
}

fn printed(command: Command) -> String {
    String::from_utf8(succeeds(command).stdout).unwrap()
}

fn transcript() -> String {
    let lines = [
        json!({"type": "user", "message": {"content": PROMPT}}),
        json!({"type": "assistant", "message": {
            "id": "r1", "model": "a-model", "stop_reason": "tool_use",
            "content": [{
                "type": "tool_use", "id": "c1", "name": "Bash",
                "input": {"command": "cargo xtask check"}
            }]
        }}),
        json!({
            "type": "user",
            "message": {"content": [
                {"type": "tool_result", "tool_use_id": "c1", "is_error": false, "content": OUTPUT}
            ]},
            "toolUseResult": {"stdout": OUTPUT, "interrupted": false}
        }),
        json!({"type": "assistant", "message": {
            "id": "r2", "model": "a-model", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "Done."}]
        }}),
    ];
    lines
        .into_iter()
        .enumerate()
        .map(|(n, mut line)| {
            line["uuid"] = json!(format!("line-{n}"));
            line["sessionId"] = json!("a-session");
            line["entrypoint"] = json!("cli");
            line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
            format!("{line}\n")
        })
        .collect()
}

#[test]
fn a_lanes_session_and_an_opened_one_with_one_transcript_differ_only_in_who_started_them() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    checkout.write_transcript(&checkout.work_tree(), LANES);
    checkout.log_the_lanes_session();
    let mut opened = checkout.show(OPENED);
    let mut lanes = checkout.show(LANES);
    assert_eq!(opened["started_by"], "person");
    assert_eq!(
        lanes["started_by"],
        json!({"lane": {"unit": 3, "attempt": 1}})
    );
    assert_eq!(
        opened["checks"],
        json!({"run": 1, "passed": 1, "failed": 0, "unknown": 0}),
        "the factory's own check, run in the shell, is a check"
    );
    for facts in [&mut opened, &mut lanes] {
        facts["session"].take();
        facts["started_by"].take();
    }
    assert_eq!(opened, lanes);
}

#[test]
fn a_lanes_session_with_no_transcript_has_the_facts_of_the_log_and_the_rest_is_unknown() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_session();
    let mut facts = checkout.show(LANES);
    for time in ["first_event", "last_event"] {
        assert!(facts[time].take().is_string(), "{time}");
    }
    assert_eq!(
        facts,
        json!({
            "session": LANES,
            "started_by": {"lane": {"unit": 3, "attempt": 1}},
            "app": "claude-code",
            "models": ["a-model"],
            "first_event": null,
            "last_event": null,
            "calls": 2,
            "failed_calls": null,
            "edits": 1,
            "checks": {"run": 3, "passed": 1, "failed": 1, "unknown": 1},
            "guards": null,
            "guides": null,
            "ended": "after_an_answer",
            "read_from": "log",
            "broken_lines": null,
        })
    );
}

#[test]
fn a_lanes_session_that_still_runs_is_read_from_its_transcript_in_its_work_tree() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_start();
    let logged = checkout.show(LANES);
    assert_eq!(
        (&logged["read_from"], &logged["calls"], &logged["ended"]),
        (&json!("log"), &json!(null), &json!("still_open"))
    );
    checkout.write_transcript(&checkout.work_tree(), LANES);
    let read = checkout.show(LANES);
    assert_eq!(
        (&read["read_from"], &read["calls"]),
        (&json!("transcript"), &json!(1))
    );
}

#[test]
fn a_lanes_session_whose_calls_the_log_lacks_has_unknown_edits_and_checks() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_session();
    rusqlite::Connection::open(wf::log_path(&checkout.state()))
        .unwrap()
        .execute("DELETE FROM event WHERE name = 'session.tool'", [])
        .unwrap();
    let facts = checkout.show(LANES);
    assert_eq!(facts["calls"], 2);
    assert_eq!(
        (&facts["edits"], &facts["checks"]),
        (&json!(null), &json!(null))
    );
}

#[test]
fn guards_and_guides_come_from_the_log_by_the_sessions_id() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    checkout.write_transcript(&checkout.root(), "another");
    checkout.log(|| {
        for (handler, answered) in [
            ("no-stash", "refusal"),
            ("no-stash", "refusal"),
            ("cheap-tests", "for_agent"),
            (wf::start::START_TEXT, "for_agent"),
        ] {
            let _hook = tracing::info_span!("hook", session = OPENED).entered();
            tracing::info!(name: "hook.answered", handler, answered, "hook.answered");
        }
        drop(tracing::info_span!("hook", session = "another").entered());
        tracing::info!(name: "guide.delivered", session = OPENED, guide = "machine-first", "guide.delivered");
    });
    let facts = checkout.show(OPENED);
    assert_eq!(facts["guards"], json!({"no-stash": 2}));
    assert_eq!(
        facts["guides"],
        json!({"cheap-tests": 1, "machine-first": 1})
    );
    let another = checkout.show("another");
    assert_eq!(
        (&another["guards"], &another["guides"]),
        (&json!({}), &json!({}))
    );
}

#[test]
fn sessions_are_listed_with_no_lanes_and_no_words_of_a_transcript() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    let all = ["list", "--since", "36500d"];
    let words = printed(checkout.facts(&all));
    assert!(words.contains(OPENED), "{words}");
    assert!(words.contains("a person"), "{words}");
    let json = printed(checkout.facts(&["list", "--since", "36500d", "--json"]));
    let shown = printed(checkout.facts(&["show", OPENED]));
    for text in [words, json, shown] {
        for private in [PROMPT, OUTPUT, "xtask"] {
            assert!(!text.contains(private), "{private:?} is in: {text}");
        }
    }
    let recent = answers(checkout.facts(&["list", "--since", "1h", "--json"]));
    assert_eq!(recent["sessions"], json!([]));
}

#[test]
fn a_session_that_is_nowhere_is_refused_with_where_to_look() {
    let checkout = Checkout::new();
    let output = checkout.facts(&["show", "nobody"]).output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("facts list"), "{said}");
}
