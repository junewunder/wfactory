#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{answers, git, make_an_empty_state, session_began, succeeds, told, wfactory};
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

    fn write_transcript(&self, folder: &Path, session: &str) -> PathBuf {
        let started_in = folder;
        let folder = self
            .config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(folder));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{session}.jsonl"));
        std::fs::write(&path, transcript(started_in)).unwrap();
        path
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

    fn write(&self, folder: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let file = folder.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    fn lands(&self, day: &str, files: &[(&str, &str)]) -> String {
        self.write(&self.root(), files);
        self.commits(day)
    }

    fn commits(&self, day: &str) -> String {
        let root = self.root();
        git(&root, &["add", "--all"]);
        let mut commit = Command::new("git");
        commit
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(["commit", "-q", "-m", "land"])
            .env("GIT_COMMITTER_DATE", format!("{day}T12:00:00Z"))
            .current_dir(&root);
        succeeds(commit);
        git(&root, &["rev-parse", "HEAD"])
    }

    fn has_an_older_work_tree(&self) -> PathBuf {
        let older = self.config.path().canonicalize().unwrap().join("older");
        let path = older.display().to_string();
        git(&self.root(), &["worktree", "add", "-q", "--detach", &path]);
        older
    }

    fn opens(&self, folder: &Path, session: &str) {
        make_an_empty_state(&self.state());
        let mut hook = wfactory(self.dir.path());
        hook.args(["hook", "claude-code"])
            .current_dir(folder)
            .env("WF_STATE_DIR", self.state());
        let started = json!({
            "hook_event_name": "SessionStart",
            "session_id": session,
            "cwd": folder,
            "source": "startup",
        });
        let output = told(hook, &started);
        assert!(output.status.success(), "{output:?}");
        self.write_transcript(folder, session);
    }

    fn harness_of(&self, session: &str) -> Value {
        self.show(session)["harness"].clone()
    }

    fn harness_since(&self, ago: &str) -> Value {
        answers(self.facts(&["harness", "--since", ago, "--json"]))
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

fn transcript(started_in: &Path) -> String {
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
            line["cwd"] = json!(started_in);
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
fn list_and_show_read_a_lanes_transcript_when_its_subagents_folder_holds_only_model_calls() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_session();
    checkout.write_transcript(&checkout.root(), OPENED);
    let own = checkout.write_transcript(&checkout.work_tree(), LANES);
    checkout.write(
        &own.with_extension(""),
        &[("subagents/model-calls/calls.jsonl.record", "{}\n")],
    );

    let listed = answers(checkout.facts(&["list", "--since", "36500d", "--json"]));
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{listed}");
    for id in [LANES, OPENED] {
        assert!(
            sessions
                .iter()
                .any(|facts| facts["session"] == id && facts["read_from"] == "transcript"),
            "keep reading {id} when a lane has no subagent transcripts: {listed}"
        );
    }
    assert_eq!(checkout.show(LANES)["read_from"], "transcript");
}

fn codex_history(thread: &str, session: &str, folder: &Path) -> String {
    let lines = [
        json!({"type": "session_meta", "payload": {
            "id": thread, "session_id": session, "cwd": folder, "source": "cli",
        }}),
        json!({"type": "event_msg", "payload": {"type": "item_completed", "item": {
            "type": "CommandExecution", "id": "1", "command": ["zsh", "-lc", "cargo xtask check"],
            "cwd": folder, "status": "completed", "exit_code": 0,
        }}}),
    ];
    lines
        .into_iter()
        .map(|mut line| {
            line["timestamp"] = json!("2026-01-01T00:00:00Z");
            format!("{line}\n")
        })
        .collect()
}

#[test]
fn a_codex_history_belongs_to_the_checkout_its_session_started_in_or_to_the_lane_that_ran_it() {
    let checkout = Checkout::new();
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let day = home.path().join("sessions/2026/01/01");
    std::fs::create_dir_all(&day).unwrap();
    checkout.log_the_lanes_session();
    for (thread, session, folder) in [
        ("here", "here", checkout.root()),
        ("its-subagent", "here", checkout.root()),
        ("elsewhere", "elsewhere", elsewhere.path().to_path_buf()),
        (LANES, LANES, checkout.work_tree()),
        (
            "someones-in-a-work-tree",
            "someones-in-a-work-tree",
            checkout.work_tree(),
        ),
    ] {
        std::fs::write(
            day.join(format!("rollout-{thread}.jsonl")),
            codex_history(thread, session, &folder),
        )
        .unwrap();
    }
    let mut list = checkout.facts(&["list", "--since", "36500d", "--json"]);
    list.env("CODEX_HOME", home.path());
    let listed = answers(list);
    let mut found: Vec<(&str, &str, &str, u64)> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|facts| {
            (
                facts["session"].as_str().unwrap(),
                facts["app"].as_str().unwrap(),
                facts["read_from"].as_str().unwrap(),
                facts["checks"]["passed"].as_u64().unwrap(),
            )
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("here", "codex", "transcript", 1),
            (LANES, "codex", "transcript", 1),
        ]
    );
}

#[test]
fn a_lanes_session_with_no_transcript_has_the_facts_of_the_log_and_the_rest_is_unknown() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_session();
    let mut facts = checkout.show(LANES);
    for time in ["first_event", "last_event"] {
        assert!(facts[time].take().is_string(), "{time}");
    }
    assert!(facts["derived_as"].take().is_object());
    assert!(facts["github_not_read"].take().is_string());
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
            "harness": {
                "commit": null,
                "server_build": null,
                "fingerprint": null,
                "pieces": null,
                "untracked_folders": [],
                "unknown": "start_not_recorded",
            },
            "ended": "after_an_answer",
            "read_from": "log",
            "broken_lines": null,
            "formats": null,
            "unknown_items": null,
            "derived_as": null,
            "for_the_person": {
                "answer": "too_early_to_say",
                "reason": "ran_within_a_day",
                "interruptions": null,
            },
            "github_not_read": null,
            "derived_another_way": false,
        })
    );
}

#[test]
fn a_lanes_session_only_the_log_has_is_unknown_and_not_unchecked() {
    let checkout = Checkout::new();
    checkout.log_the_lanes_session();
    let report = answers(checkout.facts(&["checks", "--since", "36500d", "--json"]));
    assert_eq!(report["stopped"], json!([]));
    assert_eq!(report["unknown"][0]["session"], LANES);
    assert_eq!(report["unknown"][0]["why"], "only_in_the_log");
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
fn formats_name_the_version_whose_calls_moved_and_show_no_value() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OPENED);
    let written = transcript(&checkout.root())
        .replace(
            r#""content":[{"type":"tool_use""#,
            r#""content":[{"type":"text","text":"I look."}],"actions":[{"type":"tool_use""#,
        )
        .replace(r#""uuid":"#, r#""version":"9.9.9","uuid":"#);
    assert!(written.contains(r#""actions""#), "{written}");
    let new_kind = json!({"type": "new-kind", "text": PROMPT});
    let moved = checkout.config.path().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("moved.jsonl"), format!("{written}{new_kind}\n")).unwrap();
    let folder = moved.display().to_string();
    let ask = |view: &'static str, how: &[&str]| {
        let args = [view, "--since", "36500d", "--transcripts", &folder];
        checkout.facts(&[&args[..], how].concat())
    };

    let formats = answers(ask("formats", &["--json"]))["formats"].clone();
    let of = |version: Value| {
        let mut formats = formats.as_array().unwrap().iter();
        formats.find(|of| of["version"] == version).unwrap().clone()
    };
    assert_eq!(of(Value::Null)["unknown"], json!({"tokens": 1}));
    let new = of(json!("9.9.9"));
    assert_eq!(new["sessions"], 1);
    assert_eq!(new["unknown"]["calls"], 1);
    assert_eq!(new["new_kinds_of_line"], json!({"new-kind": 1}));
    assert_eq!(
        new["lines_without_a_field"],
        json!({
            "assistant.message.usage": 2,
            "assistant.tool_use": 1,
            "user.tool_result.tool_use": 1,
        })
    );

    let words = printed(ask("formats", &[]));
    let line = words.lines().find(|line| line.contains("9.9.9")).unwrap();
    for told in [
        "claude-code",
        "calls (1)",
        "new-kind (1)",
        "no assistant.tool_use (1)",
    ] {
        assert!(line.contains(told), "{told:?} is not in: {line}");
    }
    for private in [PROMPT, OUTPUT, "xtask"] {
        assert!(!words.contains(private), "{private:?} is in: {words}");
    }
    let listed = printed(ask("list", &[]));
    assert!(
        listed.contains("1 sessions have facts that are unknown") && listed.contains("9.9.9"),
        "{listed}"
    );
}

#[test]
fn a_session_that_is_nowhere_is_refused_with_where_to_look() {
    let checkout = Checkout::new();
    let output = checkout.facts(&["show", "nobody"]).output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("facts list"), "{said}");
}

const RULES: &str = "AGENTS.md";
const LINTS: &str = "clippy.toml";
const SEED: &[(&str, &str)] = &[(RULES, "Greet."), (LINTS, ""), ("src/a.rs", "")];
const ALL: &str = "36500d";

fn piece_in(history: &Value, piece: &str) -> Value {
    let changed = history["changed"].as_array().unwrap();
    let found = changed.iter().find(|changed| changed["piece"] == piece);
    found
        .unwrap_or_else(|| panic!("no {piece} in {history}"))
        .clone()
}

fn is_known(fingerprint: &Value) -> bool {
    fingerprint.as_str().is_some_and(|text| !text.is_empty())
}

#[test]
fn two_sessions_of_one_day_differ_when_one_ran_in_an_older_work_tree() {
    let checkout = Checkout::new();
    checkout.lands("2026-01-01", SEED);
    let older = checkout.has_an_older_work_tree();
    let newest = checkout.lands("2026-01-02", &[(RULES, "Greet everyone.")]);
    checkout.opens(&checkout.root(), "in-the-fresh-one");
    checkout.opens(&older, "in-the-older-one");
    let fresh = checkout.harness_of("in-the-fresh-one");
    let old = checkout.harness_of("in-the-older-one");
    assert_eq!(fresh["commit"], json!(newest));
    for harness in [&fresh, &old] {
        assert!(is_known(&harness["fingerprint"]), "{harness}");
        assert!(is_known(&harness["pieces"][RULES]), "{harness}");
        assert_eq!(harness["unknown"], json!(null));
    }
    assert_ne!(fresh["fingerprint"], old["fingerprint"]);
    assert_ne!(fresh["pieces"][RULES], old["pieces"][RULES]);
    assert_eq!(fresh["pieces"][LINTS], old["pieces"][LINTS]);
}

#[test]
fn a_change_elsewhere_in_the_repository_leaves_the_harness_as_it_was() {
    let checkout = Checkout::new();
    let before = checkout.lands("2026-01-01", SEED);
    checkout.opens(&checkout.root(), "before");
    let after = checkout.lands("2026-01-02", &[("src/a.rs", "fn a() {}"), ("b.md", "")]);
    checkout.opens(&checkout.root(), "after");
    let (was, is) = (checkout.harness_of("before"), checkout.harness_of("after"));
    assert_eq!(
        (&was["commit"], &is["commit"]),
        (&json!(before), &json!(after))
    );
    assert_eq!(was["fingerprint"], is["fingerprint"]);
    assert_eq!(was["pieces"], is["pieces"]);
}

#[test]
fn a_piece_with_uncommitted_changes_at_the_start_is_unknown_and_the_others_are_not() {
    let checkout = Checkout::new();
    let greet = ("guides/greet.md", "Greet.");
    checkout.lands("2026-01-01", &[SEED, &[greet]].concat());
    let root = checkout.root();
    checkout.write(&root, &[(RULES, "Mine."), ("guides/new.md", "New.")]);
    checkout.opens(&root, "changed-before");
    git(&root, &["checkout", "-q", "--", RULES]);
    std::fs::remove_file(root.join("guides/new.md")).unwrap();
    let harness = checkout.harness_of("changed-before");
    let pieces = &harness["pieces"];
    assert_eq!(harness["fingerprint"], json!(null));
    assert_eq!(pieces[RULES], json!(null));
    assert_eq!(
        pieces.as_object().unwrap().get("guides/new.md"),
        Some(&json!(null))
    );
    for known in [LINTS, greet.0] {
        assert!(is_known(&pieces[known]), "{known}: {harness}");
    }
    let words = printed(checkout.facts(&["show", "changed-before"]));
    assert!(
        words.contains("uncommitted changes: AGENTS.md, guides/new.md"),
        "{words}"
    );
}

#[test]
fn an_untracked_folder_may_hold_more_so_only_the_whole_harness_is_unknown() {
    let checkout = Checkout::new();
    checkout.lands("2026-01-01", SEED);
    checkout.write(&checkout.root(), &[("sub/AGENTS.md", "More.")]);
    checkout.opens(&checkout.root(), OPENED);
    let harness = checkout.harness_of(OPENED);
    assert_eq!(harness["untracked_folders"], json!(["sub/"]));
    assert_eq!(harness["fingerprint"], json!(null));
    assert!(is_known(&harness["pieces"][RULES]), "{harness}");
}

#[test]
fn a_piece_that_lands_from_a_folder_untracked_at_the_start_is_unknown_for_that_session() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.lands("2026-01-01", SEED);
    checkout.opens(&root, "before-any-of-it");
    let new = [
        "sub/AGENTS.md",
        ".claude/skills/greet/SKILL.md",
        "crates/guards/src/greet/mod.rs",
    ];
    checkout.write(&root, &new.map(|piece| (piece, "More.")));
    checkout.opens(&root, "had-them-untracked");
    checkout.commits("2026-01-02");
    checkout.opens(&root, "had-them-committed");
    for piece in new {
        std::fs::remove_file(root.join(piece)).unwrap();
    }
    checkout.commits("2026-01-03");
    let history = checkout.harness_since(ALL);
    for piece in new {
        let changed = piece_in(&history, piece);
        assert_eq!(
            (
                &changed["sessions_unknown"],
                &changed["sessions_without_it"]
            ),
            (&json!(1), &json!(1)),
            "{changed}"
        );
        let sessions: Vec<&Value> = changed["states"]
            .as_array()
            .unwrap()
            .iter()
            .map(|state| &state["sessions"])
            .collect();
        assert_eq!(sessions, [&json!(1), &json!(1)], "{changed}");
    }
    let words = printed(checkout.facts(&["harness", "--since", ALL]));
    assert!(
        words.contains("1 session unknown, for uncommitted changes to it or an untracked folder"),
        "{words}"
    );
}

#[test]
fn a_changed_lint_of_the_workspace_changes_the_harness_and_a_changed_dependency_does_not() {
    const MANIFEST: &str = "Cargo.toml";
    const BEFORE: &str = "[workspace.lints.clippy]\ntodo = \"deny\"\n\n[workspace.dependencies]\nserde = \"1.0.1\"\n";
    let checkout = Checkout::new();
    let root = checkout.root();
    let first = checkout.lands("2026-01-01", &[SEED, &[(MANIFEST, BEFORE)]].concat());
    checkout.opens(&root, "before");
    let bumped = BEFORE.replace("1.0.1", "1.0.2");
    checkout.lands("2026-01-02", &[(MANIFEST, &bumped)]);
    checkout.opens(&root, "with-the-dependency");
    let linted = bumped.replace("deny", "allow");
    let third = checkout.lands("2026-01-03", &[(MANIFEST, &linted)]);
    checkout.opens(&root, "with-the-lint");
    let [before, dependency, lint] =
        ["before", "with-the-dependency", "with-the-lint"].map(|id| checkout.harness_of(id));
    assert!(is_known(&before["pieces"][MANIFEST]), "{before}");
    assert_eq!(before["fingerprint"], dependency["fingerprint"]);
    assert_ne!(dependency["pieces"][MANIFEST], lint["pieces"][MANIFEST]);
    assert_ne!(dependency["fingerprint"], lint["fingerprint"]);
    let changed = piece_in(&checkout.harness_since(ALL), MANIFEST);
    let commits: Vec<&Value> = changed["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|state| &state["commit"])
        .collect();
    assert_eq!(changed["kind"], "check");
    assert_eq!(commits, [&json!(first), &json!(third)]);
}

#[test]
fn a_session_whose_commit_is_gone_is_unknown_and_takes_no_other_commits_harness() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.lands("2026-01-01", SEED);
    let gone = checkout.lands("2026-01-02", &[("src/a.rs", "fn a() {}")]);
    checkout.opens(&root, OPENED);
    assert!(is_known(&checkout.harness_of(OPENED)["fingerprint"]));
    git(&root, &["reset", "-q", "--hard", "HEAD~1"]);
    git(&root, &["reflog", "expire", "--expire=now", "--all"]);
    git(&root, &["update-ref", "-d", "ORIG_HEAD"]);
    git(&root, &["gc", "-q", "--prune=now"]);
    let harness = checkout.harness_of(OPENED);
    assert_eq!(harness["commit"], json!(gone));
    assert_eq!(harness["unknown"], json!("commit_gone"));
    assert_eq!(
        (&harness["fingerprint"], &harness["pieces"]),
        (&json!(null), &json!(null))
    );
    let history = checkout.harness_since(ALL);
    assert_eq!(
        history["sessions_with_no_known_harness"],
        json!({"commit_gone": 1})
    );
}

#[test]
fn a_session_nothing_saw_start_is_unknown_though_its_work_tree_is_there() {
    let checkout = Checkout::new();
    checkout.lands("2026-01-01", SEED);
    checkout.write_transcript(&checkout.root(), OPENED);
    assert_eq!(checkout.harness_of(OPENED)["unknown"], "start_not_recorded");
}

#[test]
fn a_lanes_session_has_the_harness_of_the_commit_it_started_at_and_the_build_that_served_it() {
    let checkout = Checkout::new();
    let commit = checkout.lands("2026-01-01", SEED);
    checkout.opens(&checkout.root(), OPENED);
    checkout.log(|| {
        for (build, uncommitted_files) in
            [("aa11", r#"["src/a.rs"]"#), ("bb22", r#"["AGENTS.md"]"#)]
        {
            tracing::info!(
                name: "tools.offered", unit = 3, attempt = 1, effect = 5, build, "tools.offered"
            );
            let job = if build == "aa11" { 70 } else { 71 };
            tracing::info!(
                name: "worker.selected",
                unit = 3, attempt = 1, effect = 5, job, session = LANES, provider = "claude",
                commit, uncommitted_files, "worker.selected"
            );
        }
    });
    let lanes = checkout.harness_of(LANES);
    assert_eq!(lanes["server_build"], "aa11");
    assert_eq!(
        lanes["fingerprint"],
        checkout.harness_of(OPENED)["fingerprint"]
    );
}

#[test]
fn an_opened_session_has_the_build_of_the_server_that_first_offered_it_tools() {
    let checkout = Checkout::new();
    checkout.lands("2026-01-01", SEED);
    checkout.opens(&checkout.root(), OPENED);
    checkout.log(|| {
        for (owner_session, build) in [("one", "aa11"), ("two", "bb22")] {
            tracing::info!(
                name: "mcp.owner_session_started",
                owner_session, opened_session = 1, "mcp.owner_session_started"
            );
            tracing::info!(name: "tools.offered", owner_session, build, "tools.offered");
        }
    });
    assert_eq!(checkout.harness_of(OPENED)["server_build"], "aa11");
}

#[test]
fn the_history_dates_each_change_and_counts_the_sessions_under_each_state() {
    let checkout = Checkout::new();
    let root = checkout.root();
    let first = checkout.lands("2026-01-01", SEED);
    let older = checkout.has_an_older_work_tree();
    let second = checkout.lands("2026-01-02", &[(RULES, "Greet all."), ("src/a.rs", "//")]);
    checkout.opens(&older, "one");
    checkout.opens(&root, "two");
    checkout.opens(&root, "three");
    std::fs::remove_file(root.join(LINTS)).unwrap();
    let third = checkout.commits("2026-01-03");
    checkout.opens(&root, "four");
    let history = checkout.harness_since(ALL);
    let states = |piece: &Value| -> Vec<Value> {
        let states = piece["states"].as_array().unwrap();
        let short = |state: &Value| {
            json!([
                state["change"],
                state["at"],
                state["commit"],
                state["sessions"]
            ])
        };
        states.iter().map(short).collect()
    };
    let (rules, lints) = (piece_in(&history, RULES), piece_in(&history, LINTS));
    assert_eq!(
        states(&rules),
        [
            json!(["added", "2026-01-01T12:00:00Z", first, 1]),
            json!(["changed", "2026-01-02T12:00:00Z", second, 3]),
        ]
    );
    assert_eq!(
        (&rules["kind"], &lints["kind"]),
        (&json!("instructions"), &json!("check"))
    );
    assert_eq!(
        states(&lints),
        [
            json!(["added", "2026-01-01T12:00:00Z", first, 3]),
            json!(["removed", "2026-01-03T12:00:00Z", third, 1]),
        ]
    );
    assert_eq!(lints["sessions_without_it"], 1);
    let words = printed(checkout.facts(&["harness", "--since", ALL]));
    for said in [
        "AGENTS.md (instructions)",
        "changed  3 sessions",
        "1 session without it",
    ] {
        assert!(words.contains(said), "{said:?} is not in: {words}");
    }
    assert!(!words.contains("Greet"), "{words}");
}

#[test]
fn a_state_from_before_the_period_is_listed_with_the_change_that_ended_it() {
    let checkout = Checkout::new();
    checkout.lands("2026-01-01", SEED);
    checkout.write(&checkout.root(), &[(RULES, "Greet everyone.")]);
    git(&checkout.root(), &["commit", "-q", "-a", "-m", "land now"]);
    let history = checkout.harness_since("48h");
    let states = &history["changed"][0]["states"];
    assert_eq!(history["changed"].as_array().unwrap().len(), 1, "{history}");
    assert_eq!(
        (&states[0]["change"], &states[1]["change"]),
        (&json!("stood_before"), &json!("changed"))
    );
    assert_eq!(history["unchanged"], json!([LINTS]));
}
