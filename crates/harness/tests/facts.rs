#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{answers, git, session_began, succeeds, told, wfactory};
use wf::{Value, json};

const OPENED: &str = "opened";
const LANES: &str = "of-a-lane";
const PROMPT: &str = "add a secret greeting";
const OUTPUT: &str = "the private output";
const BUILD: [&str; 4] = ["cargo", "build", "--workspace", "--all-targets"];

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

    fn has_the_lanes_work_tree(&self) -> PathBuf {
        let work_tree = self.work_tree();
        let path = work_tree.display().to_string();
        git(
            &self.root(),
            &["worktree", "add", "-q", "--detach", path.as_str()],
        );
        work_tree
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
        test_log::captured_by(layer, write);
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

    fn has_the_lanes_job(&self) {
        std::fs::create_dir_all(self.state()).unwrap();
        wf::add_unit(&self.state(), "Greet", "", "issue").unwrap();
        self.store()
            .execute(
                "INSERT INTO job (id, name, state, spec, launched_at) VALUES (70, 'u3', 'running', '{}', 0)",
                [],
            )
            .unwrap();
    }

    fn store(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.state().join(wf::DATABASE_FILE)).unwrap()
    }

    fn log_a_refusal_from_before_there_were_guards(&self, effect: i64) {
        self.log(|| {
            tracing::info!(
                name: "shell.refused",
                unit = 3, attempt = 1, effect,
                "shell.refused"
            );
        });
    }

    fn log_a_hook_of(&self, session: &str) {
        self.log(|| drop(tracing::info_span!("hook", session).entered()));
    }

    fn log_the_lanes_session(&self) {
        self.log_the_lanes_session_with(&[
            ("running", Some(71)),
            ("pass", Some(71)),
            ("fail", Some(72)),
        ]);
    }

    fn log_the_lanes_session_with(&self, tried: &[(&str, Option<i64>)]) {
        self.log_the_lanes_start();
        self.log(|| {
            for (verdict, job) in tried {
                tracing::info!(
                    name: "check.tried",
                    unit = 3, attempt = 1, effect = 5, check = "gate", job, verdict,
                    "check.tried"
                );
            }
            let call = |name: &str, input: &str| lane::ToolCall {
                name: name.to_owned(),
                input: input.to_owned(),
                ..lane::ToolCall::default()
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
    checkout.has_the_lanes_job();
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
fn a_lanes_session_whose_job_ended_without_its_answer_has_an_unknown_end() {
    let checkout = Checkout::new();
    checkout.has_the_lanes_job();
    checkout.log_the_lanes_start();
    checkout
        .store()
        .execute(
            "UPDATE job SET state = 'stopped', ended_at = 1 WHERE id = 70",
            [],
        )
        .unwrap();
    let before_its_end_is_logged = checkout.show(LANES);
    assert_eq!(
        (
            &before_its_end_is_logged["ended"],
            &before_its_end_is_logged["last_event"]
        ),
        (&json!(null), &json!(null))
    );
    checkout.log(|| tracing::info!(name: "job.ended", id = 70, "job.ended"));
    let stopped = checkout.show(LANES);
    assert_eq!(stopped["ended"], json!(null));
    assert!(stopped["last_event"].is_string(), "{stopped}");
}

#[test]
fn a_lanes_session_whose_job_nothing_tells_of_has_an_unknown_end() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_start();
    assert_eq!(checkout.show(LANES)["ended"], json!(null));
}

#[test]
fn a_check_the_log_says_never_started_is_no_run() {
    for (verdict, job, run) in [
        ("no_verdict", None, 0),
        ("building", Some(71), 0),
        ("no_verdict", Some(71), 1),
        ("running", Some(71), 1),
    ] {
        let checkout = Checkout::new();
        checkout.log_the_lanes_session_with(&[(verdict, job)]);
        let run_in_the_shell = 1;
        assert_eq!(
            checkout.show(LANES)["checks"]["run"],
            json!(run + run_in_the_shell),
            "{verdict} with job {job:?}"
        );
    }
}

#[test]
fn a_lanes_session_refused_an_offered_command_has_that_guard_whether_or_not_it_still_runs() {
    let checkout = Checkout::new();
    checkout.has_the_lanes_job();
    checkout.log_the_lanes_start();
    checkout.log_a_hook_of(LANES);
    let ask = json!({
        "prompt": "", "time_limit": "PT1H", "memory_max": null, "may_run": [],
        "may_start": [{"name": "build", "command": BUILD, "time_limit": "PT1H", "memory_max": null}],
    });
    session_began(&checkout.state(), 5, 1, &ask);
    assert_eq!(checkout.show(LANES)["guards"], json!({}));
    let work_tree = checkout.has_the_lanes_work_tree();
    let mut hook = wfactory(checkout.dir.path());
    hook.args(["hook", "claude-code"])
        .current_dir(&work_tree)
        .env("WF_STATE_DIR", checkout.state())
        .env("WF_UNIT", "3")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "5");
    let asked = json!({
        "hook_event_name": "PreToolUse",
        "session_id": LANES,
        "cwd": work_tree,
        "tool_name": "Bash",
        "tool_input": {"command": BUILD.join(" ")},
    });
    let answer: Value = serde_json::from_slice(&told(hook, &asked).stdout).unwrap();
    assert_eq!(
        answer["hookSpecificOutput"]["permissionDecision"], "deny",
        "{answer}"
    );
    assert_eq!(checkout.show(LANES)["guards"], json!({"offered": 1}));
    checkout.write_transcript(&work_tree, LANES);
    assert_eq!(checkout.show(LANES)["guards"], json!({"offered": 1}));
}

#[test]
fn a_refusal_from_before_guards_named_no_session_and_is_the_steps_own_or_leaves_the_guards_unknown()
{
    let checkout = Checkout::new();
    checkout.log_the_lanes_start();
    checkout.log_a_hook_of(LANES);
    checkout.log_a_refusal_from_before_there_were_guards(5);
    assert_eq!(checkout.show(LANES)["guards"], json!(null));
    checkout.log_the_lanes_session();
    assert_eq!(checkout.show(LANES)["guards"], json!({"offered": 1}));
    checkout.log_a_refusal_from_before_there_were_guards(6);
    assert_eq!(checkout.show(LANES)["guards"], json!({"offered": 1}));
}

#[test]
fn a_guide_alone_does_not_say_that_no_guard_fired() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    checkout.log(|| {
        tracing::info!(name: "guide.delivered", session = OPENED, guide = "machine-first", "guide.delivered");
    });
    let facts = checkout.show(OPENED);
    assert_eq!(
        (&facts["guards"], &facts["guides"]),
        (&json!(null), &json!({"machine-first": 1}))
    );
}

#[test]
fn a_guide_the_hook_gives_is_counted_once_and_under_its_own_name() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    let root = checkout.root();
    for (name, text) in [
        (
            "guides/greet.md",
            "+++\ncue = \"This may greet.\"\npaths = [\"src/**\"]\n+++\n\nGreet everyone.\n",
        ),
        ("src/a.rs", ""),
    ] {
        std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
        std::fs::write(root.join(name), text).unwrap();
    }
    let mut hook = wfactory(checkout.dir.path());
    hook.args(["hook", "claude-code"])
        .current_dir(&root)
        .env("WF_STATE_DIR", checkout.state());
    let edited = json!({
        "hook_event_name": "PostToolUse",
        "session_id": OPENED,
        "cwd": root,
        "tool_name": "Edit",
        "tool_input": {"file_path": root.join("src/a.rs")},
        "tool_response": {},
    });
    let answer: Value = serde_json::from_slice(&told(hook, &edited).stdout).unwrap();
    assert_eq!(
        answer["hookSpecificOutput"]["additionalContext"],
        "Greet everyone."
    );
    let answers: Vec<Value> = support::logged(&checkout.state(), "hook.answered")
        .iter()
        .map(|answered| answered["handler"].clone())
        .collect();
    assert_eq!(answers, ["guides"]);
    assert_eq!(checkout.show(OPENED)["guides"], json!({"greet": 1}));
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
            ("guides", "refusal"),
        ] {
            let _hook = tracing::info_span!("hook", session = OPENED).entered();
            tracing::info!(name: "hook.answered", handler, answered, "hook.answered");
        }
        drop(tracing::info_span!("hook", session = "another").entered());
        tracing::info!(name: "guide.delivered", session = OPENED, guide = "machine-first", "guide.delivered");
        tracing::info!(name: "guard.fired", session = "another", guard = "only-watches", watching = true, "guard.fired");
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
