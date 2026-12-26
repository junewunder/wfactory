#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

struct Session {
    unit: i64,
    attempt: u32,
    job: i64,
    workspace: &'static str,
    submit: &'static [&'static str],
    calls: Vec<(&'static str, Value)>,
}

fn bash(command: &str) -> (&'static str, Value) {
    ("Bash", json!({"command": command, "description": "a step"}))
}

fn file(tool: &'static str, path: &str) -> (&'static str, Value) {
    (tool, json!({"file_path": path, "content": "x"}))
}

fn stream_json(calls: &[(&'static str, Value)]) -> String {
    calls
        .iter()
        .map(|(tool, input)| {
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": tool, "input": input}
            ]}})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn log_sessions(state_dir: &Path, sessions: &[Session]) {
    let (layer, guard) = logdb::open(
        &state_dir.join("log.db"),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || {
        for session in sessions {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(session.unit),
                attempt: session.attempt,
                effect: session.job,
                job: jobs::JobId(session.job),
                workspace: Path::new(session.workspace),
                submit_command: &session
                    .submit
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&stream_json(&session.calls)),
            });
        }
    });
    drop(guard);
}

const WF_SUBMIT: &[&str] = &["/usr/local/bin/wf", "submit"];
const TOY_SUBMIT: &[&str] = &["/opt/toy/target/release/toy", "submit"];

const PYTHON_HEREDOC: &str =
    "python3 - <<'EOF'\nimport json\nprint(json.load(open('a.json'))['x'])\nEOF";
const PYTHON_HEREDOC_OTHER_LITERALS: &str =
    "python3 <<EOF\nimport json\n\nprint(json.load(open(\"b.json\"))[\"y\"])  # again\nEOF";

fn fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    for (title, kind) in [
        ("one", "fix"),
        ("two", "fix"),
        ("three", "review"),
        ("four", "shell"),
        ("five", "shell"),
        ("six", "submits"),
        ("seven", "submits"),
    ] {
        wf::add_unit(state_dir, title, "", kind).unwrap();
    }
    log_sessions(
        state_dir,
        &[
            Session {
                unit: 1,
                attempt: 1,
                job: 10,
                submit: WF_SUBMIT,
                workspace: "/w/t1",
                calls: vec![
                    bash("cat src/lib.rs"),
                    file("Read", "/w/t1/src/main.rs"),
                    bash(PYTHON_HEREDOC),
                    file("Edit", "/w/t1/src/lib.rs"),
                    bash("cargo test -p one"),
                ],
            },
            Session {
                unit: 1,
                attempt: 1,
                job: 11,
                submit: WF_SUBMIT,
                workspace: "/w/t1",
                calls: vec![
                    file("Read", "/w/t1/src/main.rs"),
                    bash("cat src/other.rs && git status"),
                    file("Write", "/w/t1/src/new.rs"),
                ],
            },
            Session {
                unit: 2,
                attempt: 1,
                job: 12,
                submit: WF_SUBMIT,
                workspace: "/w/t2",
                calls: vec![
                    bash(PYTHON_HEREDOC_OTHER_LITERALS),
                    bash("git status"),
                    bash("git log --oneline"),
                    bash("cat ./src/lib.rs"),
                ],
            },
            Session {
                unit: 3,
                attempt: 1,
                job: 13,
                submit: WF_SUBMIT,
                workspace: "/w/t3",
                calls: vec![
                    bash("git diff --stat"),
                    bash("git diff --stat"),
                    bash("git diff --stat"),
                    bash("just check"),
                ],
            },
            Session {
                unit: 3,
                attempt: 2,
                job: 14,
                submit: WF_SUBMIT,
                workspace: "/w/t3b",
                calls: vec![bash("just check")],
            },
            Session {
                unit: 4,
                attempt: 1,
                job: 15,
                submit: WF_SUBMIT,
                workspace: "/w/t4",
                calls: vec![
                    bash("cat src/a.py 2>/dev/null"),
                    bash("cat >src/a.py <<'EOF'\nx = 1\nEOF"),
                    bash("python3 -m unittest 2>&1 | tail -n 5"),
                ],
            },
            Session {
                unit: 5,
                attempt: 1,
                job: 16,
                submit: WF_SUBMIT,
                workspace: "/w/t5",
                calls: vec![
                    bash("cat src/a.py"),
                    bash("ls > /dev/null"),
                    bash("echo 'x > src/a.py'"),
                    bash("sed -i 's/1/2/' src/a.py"),
                ],
            },
            Session {
                unit: 6,
                attempt: 1,
                job: 17,
                submit: TOY_SUBMIT,
                workspace: "/w/t6",
                calls: vec![
                    bash("just test"),
                    bash(
                        "/opt/toy/target/release/toy submit --outcome needs --report 'which one?'",
                    ),
                ],
            },
            Session {
                unit: 7,
                attempt: 1,
                job: 18,
                submit: TOY_SUBMIT,
                workspace: "/w/t7",
                calls: vec![
                    file("Edit", "/w/t7/src/a.py"),
                    bash("just test"),
                    bash(
                        "cd /w/t7 && /opt/toy/target/release/toy submit --outcome done --report \"wrote it\"",
                    ),
                ],
            },
        ],
    );
    temp
}

fn report(state_dir: &Path, args: &[&str]) -> Value {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(["--json", "report", "tools"])
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn kind<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|kind| kind["kind"] == name)
        .unwrap_or_else(|| panic!("no kind {name} in {report}"))
}

fn shapes(recurring: &Value) -> Vec<(String, u64, u64)> {
    recurring
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["shape"].as_str().unwrap().to_owned(),
                item["sessions"].as_u64().unwrap(),
                item["calls"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_kinds_sessions_calls_and_tools_are_counted_per_session_by_its_job() {
    let temp = fixture();
    let all = report(temp.path(), &[]);
    let fix = kind(&all, "fix");
    assert_eq!(fix["sessions"], 3, "two sessions in one attempt are two");
    assert_eq!(fix["calls"], 12);
    assert_eq!(fix["calls_per_session"], json!({"median": 4.0, "p90": 5.0}));
    assert_eq!(
        fix["by_tool"],
        json!([
            {"tool": "Bash", "calls": 8, "share": 8.0 / 12.0},
            {"tool": "Read", "calls": 2, "share": 2.0 / 12.0},
            {"tool": "Edit", "calls": 1, "share": 1.0 / 12.0},
            {"tool": "Write", "calls": 1, "share": 1.0 / 12.0},
        ])
    );
}

#[test]
fn a_log_of_whole_commands_and_one_of_cut_commands_report_the_same() {
    let command = [
        String::from("claude"),
        "Greet the world. ".repeat(4_000),
        String::from("--model"),
    ];
    let [whole, cut] = [format!("{command:?}"), os::logged_argv(&command)].map(|argv| {
        let temp = fixture();
        let log = rusqlite::Connection::open(temp.path().join("log.db")).unwrap();
        for (name, fields) in [
            ("job.launched", json!({"id": 10, "argv": argv})),
            ("os.run", json!({"command": argv, "code": 0, "took_ms": 9})),
        ] {
            log.execute(
                "INSERT INTO event (at, level, target, name, span, invocation, fields)
                 SELECT max(at), 'INFO', 'fixture', ?1, NULL, 'fixture', ?2 FROM event",
                [name, &fields.to_string()],
            )
            .unwrap();
        }
        report(temp.path(), &[])
    });
    assert_eq!(kind(&whole, "fix")["sessions"], 3);
    assert_eq!(whole, cut);
}

#[test]
fn calls_before_the_first_edit_count_a_session_without_one_whole() {
    let temp = fixture();
    let fix = kind(&report(temp.path(), &[]), "fix").clone();
    assert_eq!(
        fix["before_first_edit"],
        json!({
            "calls": {"median": 3.0, "p90": 4.0},
            "share": {"median": 2.0 / 3.0, "p90": 1.0},
            "sessions_without_an_edit": 1,
        })
    );
}

#[test]
fn commands_differing_only_in_a_path_group_and_different_subcommands_do_not() {
    let temp = fixture();
    let fix = kind(&report(temp.path(), &[]), "fix").clone();
    assert_eq!(
        shapes(&fix["commands"]),
        [
            (String::from("cat <path>"), 3, 3),
            (String::from("git status"), 2, 2),
        ],
        "git log ran once and cargo test once, so neither recurs; the inline scripts are not commands"
    );
    assert_eq!(fix["commands"][0]["example"], "cat src/lib.rs");
}

#[test]
fn inline_scripts_differing_only_in_literals_and_layout_group_together() {
    let temp = fixture();
    let fix = kind(&report(temp.path(), &[]), "fix").clone();
    assert_eq!(
        shapes(&fix["inline_scripts"]),
        [(
            String::from("python: import json print(json.load(open(<str>))[<str>])"),
            2,
            2
        )]
    );
    assert_eq!(fix["inline_scripts"][0]["example"], PYTHON_HEREDOC);
}

#[test]
fn reads_from_the_read_tool_and_cat_meet_relative_to_each_work_tree() {
    let temp = fixture();
    let fix = kind(&report(temp.path(), &[]), "fix").clone();
    assert_eq!(
        shapes(&fix["reads"]),
        [
            (String::from("src/lib.rs"), 2, 2),
            (String::from("src/main.rs"), 2, 2),
        ]
    );
}

#[test]
fn a_bash_call_that_writes_a_file_in_the_work_tree_is_the_first_edit() {
    let temp = fixture();
    let shell = kind(&report(temp.path(), &["--kind", "shell"]), "shell").clone();
    assert_eq!(
        shell["before_first_edit"],
        json!({
            "calls": {"median": 1.0, "p90": 3.0},
            "share": {"median": 1.0 / 3.0, "p90": 3.0 / 4.0},
            "sessions_without_an_edit": 0,
        }),
        "the heredoc redirect is the first session's second call; the second session's first write is sed -i, after a redirect to /dev/null and a > inside quotes"
    );
    assert_eq!(
        shapes(&shell["reads"]),
        [(String::from("src/a.py"), 2, 2)],
        "cat on a file through Bash is a read, with no Read tool call in either session"
    );
}

#[test]
fn the_submit_the_prompt_named_is_a_call_by_tool_but_not_a_recurring_command_or_a_lookup() {
    let temp = fixture();
    let submits = kind(&report(temp.path(), &["--kind", "submits"]), "submits").clone();
    assert_eq!(
        submits["by_tool"],
        json!([
            {"tool": "Bash", "calls": 4, "share": 4.0 / 5.0},
            {"tool": "Edit", "calls": 1, "share": 1.0 / 5.0},
        ]),
        "a submit is a real call, so the totals keep it"
    );
    assert_eq!(
        shapes(&submits["commands"]),
        [(String::from("just test"), 2, 2)],
        "both sessions ran the factory's submit, which the harness asked for, not a missing tool"
    );
    assert_eq!(
        submits["before_first_edit"],
        json!({
            "calls": {"median": 0.0, "p90": 1.0},
            "share": {"median": 0.0, "p90": 1.0},
            "sessions_without_an_edit": 1,
        }),
        "the session that only asked a question looked up one thing before it submitted, not two"
    );
}

#[test]
fn a_call_to_the_submit_tool_is_the_sessions_submit_too() {
    let temp = tempfile::tempdir().unwrap();
    for title in ["eight", "nine"] {
        wf::add_unit(temp.path(), title, "", "tools").unwrap();
    }
    let submit = |outcome: &str| {
        (
            "mcp__wf__submit",
            json!({"outcome": outcome, "report": "x"}),
        )
    };
    log_sessions(
        temp.path(),
        &[
            Session {
                unit: 1,
                attempt: 1,
                job: 20,
                submit: TOY_SUBMIT,
                workspace: "/w/t8",
                calls: vec![
                    ("mcp__wf__read_inputs", json!({})),
                    ("mcp__wf__run_check", json!({"check": "tests"})),
                    submit("needs"),
                ],
            },
            Session {
                unit: 2,
                attempt: 1,
                job: 21,
                submit: TOY_SUBMIT,
                workspace: "/w/t9",
                calls: vec![
                    file("Edit", "/w/t9/src/a.py"),
                    ("mcp__wf__run_check", json!({"check": "tests"})),
                    submit("done"),
                ],
            },
        ],
    );
    let tools = kind(&report(temp.path(), &[]), "tools").clone();
    assert_eq!(
        tools["by_tool"][0],
        json!({"tool": "mcp__wf__run_check", "calls": 2, "share": 2.0 / 6.0}),
    );
    assert!(
        tools["by_tool"]
            .as_array()
            .unwrap()
            .contains(&json!({"tool": "mcp__wf__submit", "calls": 2, "share": 2.0 / 6.0})),
        "a submit is a real call, so the totals keep it: {}",
        tools["by_tool"]
    );
    assert_eq!(
        tools["before_first_edit"],
        json!({
            "calls": {"median": 0.0, "p90": 2.0},
            "share": {"median": 0.0, "p90": 1.0},
            "sessions_without_an_edit": 1,
        }),
        "the session that only asked a question looked up two things before it submitted, not three"
    );
}

#[test]
fn distinct_sessions_rank_above_one_session_calling_in_a_loop() {
    let temp = fixture();
    let review = kind(&report(temp.path(), &[]), "review").clone();
    assert_eq!(
        shapes(&review["commands"]),
        [
            (String::from("just check"), 2, 2),
            (String::from("git diff --stat"), 1, 3),
        ]
    );
}

#[test]
fn kind_and_since_narrow_the_report() {
    let temp = fixture();
    let only_review = report(temp.path(), &["--kind", "review"]);
    assert_eq!(
        only_review["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind["kind"].clone())
            .collect::<Vec<_>>(),
        ["review"]
    );
    rusqlite::Connection::open(temp.path().join("log.db"))
        .unwrap()
        .execute(
            "UPDATE event SET at = at - 3600000000 WHERE json_extract(fields, '$.job') = 14",
            [],
        )
        .unwrap();
    let recent = report(temp.path(), &["--kind", "review", "--since", "30m"]);
    let review = kind(&recent, "review");
    assert_eq!(
        (&review["sessions"], &review["calls"]),
        (&json!(1), &json!(4))
    );
    assert_eq!(
        shapes(&review["commands"]),
        [(String::from("git diff --stat"), 1, 3)]
    );
    assert_eq!(
        report(temp.path(), &["--kind", "nothing"]),
        json!({"kinds": []})
    );
}

#[test]
fn the_json_names_every_section_and_the_text_reads_as_a_report() {
    let temp = fixture();
    let fix = kind(&report(temp.path(), &[]), "fix").clone();
    assert_eq!(
        fix["requests"],
        json!([]),
        "Return an empty list when no check or job requests recur"
    );
    let keys: Vec<&String> = fix.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "kind",
            "step",
            "sessions",
            "calls",
            "calls_per_session",
            "by_tool",
            "before_first_edit",
            "requests",
            "commands",
            "inline_scripts",
            "reads"
        ]
    );
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), temp.path())
        .args(["report", "tools", "--top", "1"])
        .env("WF_STATE_DIR", temp.path())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("kind fix: 3 sessions, 12 tool calls, per session median 4, p90 5"),
        "{text}"
    );
    assert!(
        text.contains("calls before the first edit: median 3 (67% of the session), p90 4 (100%); sessions without an edit: 1"),
        "{text}"
    );
    assert!(
        text.contains("recurring check and job requests: none recur"),
        "{text}"
    );
    assert!(text.contains("python: import json"), "{text}");
    assert!(
        !text.contains("git status"),
        "--top 1 shows one per list: {text}"
    );
}

#[test]
fn a_reviewers_calls_are_counted_apart_from_the_sessions_of_its_kind() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf::add_unit(state_dir, "one", "", "fix").unwrap();
    log_sessions(
        state_dir,
        &[Session {
            unit: 1,
            attempt: 1,
            job: 10,
            submit: WF_SUBMIT,
            workspace: "/w/t1",
            calls: vec![file("Edit", "/w/t1/src/lib.rs"), bash("cargo test")],
        }],
    );
    let (layer, guard) = logdb::open(
        &state_dir.join("log.db"),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    let submit: Vec<String> = WF_SUBMIT.iter().map(|word| (*word).to_owned()).collect();
    test_log::captured_by(layer, || {
        for job in [11, 12] {
            lane::log_review_ended(&lane::ReviewEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect: job,
                reviewed: &lane::Reviewed::Pass {
                    report: String::from("right"),
                },
                session: None,
                diffed_from: None,
                what_else: None,
                reviewer: Some(lane::Reviewer {
                    job: jobs::JobId(job),
                    workspace: Path::new("/w/t1"),
                    submit_command: &submit,
                    transcript: &lane::parse_stream_json(&stream_json(&[
                        file("Read", "/w/t1/src/lib.rs"),
                        bash("git diff --stat"),
                        bash("/usr/local/bin/wf submit --outcome pass --report right"),
                    ])),
                }),
            });
        }
    });
    drop(guard);
    let all = report(state_dir, &[]);
    let kinds: Vec<(&str, &str, u64, u64)> = all["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| {
            (
                kind["kind"].as_str().unwrap(),
                kind["step"].as_str().unwrap(),
                kind["sessions"].as_u64().unwrap(),
                kind["calls"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(kinds, [("fix", "session", 1, 2), ("fix", "review", 2, 6)]);
    let reviews = &all["kinds"][1];
    assert_eq!(reviews.get("before_first_edit"), None);
    assert_eq!(
        shapes(&reviews["commands"]),
        [(String::from("git diff --stat"), 2, 2)],
        "the reviewer's submit is not a recurring command"
    );
    assert_eq!(
        shapes(&reviews["reads"]),
        [(String::from("src/lib.rs"), 2, 2)]
    );
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(["report", "tools"])
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("reviews of kind fix: 2 reviews, 6 tool calls, per review median 3, p90 3"),
        "{text}"
    );
    assert_eq!(
        text.matches("calls before the first edit").count(),
        1,
        "a reviewer never edits, so only sessions get that line: {text}"
    );
}

#[test]
fn a_log_with_no_tool_calls_says_so() {
    let temp = tempfile::tempdir().unwrap();
    drop(store::Store::open(&temp.path().join("state.db"), uuid::Uuid::now_v7()).unwrap());
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), temp.path())
        .args(["report", "tools"])
        .env("WF_STATE_DIR", temp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "no session logged a tool call\n"
    );
}

#[test]
fn requests_count_names_across_sessions_and_keep_waits_distinct_from_job_starts() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf::add_unit(state, "one", "", "fix").unwrap();
    let session = |job, calls| Session {
        unit: 1,
        attempt: 1,
        job,
        submit: WF_SUBMIT,
        workspace: "/w/t1",
        calls,
    };
    let check = ("mcp__wf__run_check", json!({"check":"tests"}));
    let start = ("mcp__wf__start_job", json!({"name":"tests"}));
    let on_one = ("mcp__wf__start_job", json!({"name":"tests","target":"one"}));
    log_sessions(
        state,
        &[
            session(
                1,
                vec![
                    check.clone(),
                    (
                        "mcp__wf__run_check",
                        json!({"check":"tests","wait_seconds":0}),
                    ),
                    (
                        "mcp__wf__run_check",
                        json!({"check":"tests","restart":true}),
                    ),
                    start.clone(),
                    ("mcp__wf__job", json!({"id":1})),
                    ("mcp__wf__start_job", json!({"job":"tests"})),
                    on_one.clone(),
                    on_one,
                ],
            ),
            session(2, vec![start, ("mcp__other__run_check", check.1)]),
        ],
    );
    let all = report(state, &["--since", "7d"]);
    assert_eq!(
        shapes(&kind(&all, "fix")["requests"]),
        [
            ("start_job tests".into(), 2, 2),
            ("run_check tests".into(), 1, 3),
            ("start_job tests one".into(), 1, 2),
        ],
        "Rank distinct sessions ahead of repeat calls and count only wf requests with a name"
    );
    let top = report(state, &["--top", "1"]);
    assert_eq!(
        shapes(&kind(&top, "fix")["requests"]),
        [("start_job tests".into(), 2, 2)]
    );
}

struct Transcripts {
    temp: tempfile::TempDir,
}

struct Line {
    cwd: &'static str,
    at: String,
    sidechain: bool,
    call: (&'static str, Value),
}

fn line(cwd: &'static str, call: (&'static str, Value)) -> Line {
    Line {
        cwd,
        at: String::from("2026-01-02T03:04:05.678Z"),
        sidechain: false,
        call,
    }
}

impl Line {
    fn written(&self) -> String {
        let (tool, input) = &self.call;
        let written = json!({
            "type": "assistant", "sessionId": "same-in-every-file",
            "cwd": self.cwd, "timestamp": self.at, "isSidechain": self.sidechain,
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "next"},
                {"type": "tool_use", "id": "toolu", "name": tool, "input": input},
            ]},
        });
        format!("{written}\n")
    }
}

impl Transcripts {
    fn new() -> Transcripts {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("transcripts")).unwrap();
        std::fs::create_dir_all(temp.path().join("repo")).unwrap();
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(temp.path().join("repo"))
            .status()
            .unwrap();
        assert!(made.success());
        Transcripts { temp }
    }

    fn session(self, file: &str, lines: &[Line]) -> Transcripts {
        let path = self.temp.path().join("transcripts").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines.iter().map(Line::written).collect();
        std::fs::write(path, text).unwrap();
        self
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.temp.path())
            .args(args)
            .args(["report", "tools", "--transcripts", "../transcripts"])
            .current_dir(self.temp.path().join("repo"))
            .env_remove("WF_STATE_DIR")
            .output()
            .unwrap();
        assert!(
            !self.temp.path().join("repo/.wf").exists(),
            "Read transcripts without making a state directory"
        );
        output
    }

    fn report(&self) -> Value {
        let output = self.run(&["--json"]);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn transcripts_rank_by_file_with_no_state_directory_before_or_after() {
    let twice = || [0, 1].map(|_| line("/w/a", bash("git status")));
    let transcripts = Transcripts::new()
        .session("one.jsonl", &twice())
        .session("two.jsonl", &twice())
        .session("three.jsonl", &twice())
        .session(
            "looping.jsonl",
            &(0..30)
                .map(|_| line("/w/a", bash("just check")))
                .collect::<Vec<_>>(),
        );
    let report = transcripts.report();
    let listed = kind(&report, "transcript");
    assert_eq!(listed["sessions"], 4, "no two files are one session");
    assert_eq!(
        shapes(&listed["commands"]),
        [
            (String::from("git status"), 3, 6),
            (String::from("just check"), 1, 30),
        ]
    );
    let text = transcripts.run(&[]);
    assert!(text.status.success(), "{text:?}");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.starts_with("kind transcript: 4 sessions, 36 tool calls"),
        "{text}"
    );
}

#[test]
fn transcript_reads_and_edits_are_relative_to_the_directory_on_each_calls_line() {
    let report = Transcripts::new()
        .session(
            "one.jsonl",
            &[
                line("/w/a", file("Read", "/w/a/src/lib.rs")),
                line("/w/b", file("Read", "/w/b/src/lib.rs")),
                line("/w/b", bash("echo x > /w/b/new.rs")),
            ],
        )
        .session("two.jsonl", &[line("/w/c", bash("cat src/lib.rs"))])
        .report();
    let listed = kind(&report, "transcript");
    assert_eq!(
        shapes(&listed["reads"]),
        [(String::from("src/lib.rs"), 2, 3)]
    );
    assert_eq!(listed["before_first_edit"]["sessions_without_an_edit"], 1);
}

#[test]
fn a_subagents_transcript_is_a_session_of_its_own_listed_apart() {
    let subagent = Line {
        sidechain: true,
        ..line("/w/a", bash("git status"))
    };
    let report = Transcripts::new()
        .session("one.jsonl", &[line("/w/a", bash("git status"))])
        .session("one/subagents/agent-1.jsonl", &[subagent])
        .report();
    assert_eq!(kind(&report, "transcript")["sessions"], 1);
    assert_eq!(kind(&report, "subagent")["sessions"], 1);
}

#[test]
fn since_reads_the_time_on_a_transcripts_line() {
    let recent = Line {
        at: jiff::Timestamp::MAX.to_string(),
        ..line("/w/a", bash("just check"))
    };
    let transcripts =
        Transcripts::new().session("one.jsonl", &[line("/w/a", bash("git status")), recent]);
    let output = command_in_world(
        env!("CARGO_BIN_EXE_wf-without-guides"),
        transcripts.temp.path(),
    )
    .args([
        "--json",
        "report",
        "tools",
        "--since",
        "1h",
        "--transcripts",
    ])
    .arg(transcripts.temp.path().join("transcripts"))
    .output()
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(kind(&report, "transcript")["calls"], 1);
}

#[test]
fn a_folder_with_no_transcript_is_refused_with_where_to_find_one() {
    let output = Transcripts::new().run(&[]);
    assert!(!output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("~/.claude/projects"), "{said}");
}

struct Worktrees {
    _temp: tempfile::TempDir,
    root: PathBuf,
    main: PathBuf,
}

impl Worktrees {
    fn new() -> Worktrees {
        Worktrees::made_with(|_| vec![String::from("init"), String::from("-q")])
    }

    fn with_its_git_dir_at(store: &str) -> Worktrees {
        Worktrees::made_with(|root| {
            let store = root.join(store);
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
            vec![
                String::from("init"),
                String::from("-q"),
                format!("--separate-git-dir={}", store.display()),
            ]
        })
    }

    fn made_with(init: impl Fn(&Path) -> Vec<String>) -> Worktrees {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("site.example");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(root.join("config/projects")).unwrap();
        let made = Worktrees {
            _temp: temp,
            root,
            main,
        };
        let init = init(&made.root);
        made.git(&init.iter().map(String::as_str).collect::<Vec<_>>());
        std::fs::write(made.main.join("tracked"), "x").unwrap();
        made.git(&["add", "tracked"]);
        made.git(&["commit", "-q", "-m", "first"]);
        made
    }

    fn git(&self, args: &[&str]) {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&self.main)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn linked(&self, at: &str) -> PathBuf {
        let tree = self.root.join(at);
        self.git(&["worktree", "add", "-q", "--detach", tree.to_str().unwrap()]);
        tree
    }

    fn folder(&self, worktree: &Path) -> PathBuf {
        self.root
            .join("config/projects")
            .join(lane::project_dir_name(worktree))
    }

    fn session_in(&self, worktree: &Path) {
        self.session_that_ran_in(worktree, &[]);
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), &self.root)
            .args(["report", "tools"])
            .args(args)
            .current_dir(&self.root)
            .env("CLAUDE_CONFIG_DIR", self.root.join("config"))
            .env_remove("WF_STATE_DIR")
            .output()
            .unwrap()
    }

    fn report(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["--json"], args].concat());
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn read(&self, worktree: &Path) -> Value {
        json!({"worktree": worktree, "folder": self.folder(worktree)})
    }
}

#[test]
fn a_checkout_is_read_with_its_worktrees_from_whichever_of_them_is_named() {
    let trees = Worktrees::new();
    let linked = trees.linked("linked");
    let quiet = trees.linked("quiet");
    let only_notes = trees.linked("only-notes");
    std::fs::create_dir_all(trees.folder(&only_notes).join("memory")).unwrap();
    trees.session_in(&trees.main);
    trees.session_in(&linked);
    assert!(
        trees.folder(&trees.main).ends_with(
            trees
                .main
                .to_str()
                .unwrap()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "-")
        ),
        "a dot in the path is a dash in the folder's name"
    );
    std::fs::create_dir_all(trees.main.join("below")).unwrap();
    for named in ["site.example", "site.example/below", "linked"] {
        let report = trees.report(&["--checkout", named]);
        assert_eq!(kind(&report, "transcript")["sessions"], 2, "{named}");
        assert_eq!(
            report["checkout"],
            json!({
                "read": [trees.read(&trees.main), trees.read(&linked)],
                "worktrees_without_transcripts": [only_notes, quiet],
                "worktrees_in_the_state_dir": [],
            }),
            "{named}"
        );
    }
    let text = trees.run(&["--checkout", "site.example"]);
    let text = String::from_utf8(text.stdout).unwrap();
    for shown in [
        trees.folder(&trees.main),
        trees.folder(&linked),
        quiet,
        only_notes,
    ] {
        assert!(text.contains(shown.to_str().unwrap()), "{shown:?}: {text}");
    }
    assert!(
        !trees.main.join(".wf").exists() && !trees.root.join(".wf").exists(),
        "Read a checkout's transcripts without making a state directory"
    );
}

#[test]
fn a_work_tree_in_the_state_directory_is_not_read() {
    let trees = Worktrees::new();
    let lanes = trees.linked("site.example/.wf/work/unit-1-a1");
    let elsewhere = trees.linked("state/work/unit-2-a1");
    for tree in [&trees.main, &lanes, &elsewhere] {
        trees.session_in(tree);
    }
    let by_default = trees.report(&["--checkout", "site.example"]);
    assert_eq!(
        by_default["checkout"]["worktrees_in_the_state_dir"],
        json!([lanes])
    );
    assert_eq!(kind(&by_default, "transcript")["sessions"], 2);
    let named = trees.report(&["--checkout", "site.example", "--state-dir", "state"]);
    assert_eq!(
        named["checkout"]["worktrees_in_the_state_dir"],
        json!([elsewhere])
    );
    assert_eq!(kind(&named, "transcript")["sessions"], 2);
}

#[test]
fn a_checkout_with_no_transcript_folder_is_refused_with_where_it_looked_and_what_to_pass() {
    let trees = Worktrees::new();
    let output = trees.run(&["--checkout", "site.example"]);
    assert!(!output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    let projects = trees.root.join("config/projects");
    assert!(said.contains(projects.to_str().unwrap()), "{said}");
    assert!(said.contains("--transcripts DIR"), "{said}");
    let outside = trees.run(&["--checkout", "config"]);
    assert!(!outside.status.success());
    let said = String::from_utf8(outside.stderr).unwrap();
    assert!(said.contains("not in a git checkout"), "{said}");
}

#[test]
fn several_transcript_folders_and_a_checkout_are_read_together_and_no_file_twice() {
    let trees = Worktrees::new();
    let removed = trees.root.join("removed");
    let other = trees.root.join("other");
    for tree in [&trees.main, &removed, &other] {
        trees.session_in(tree);
    }
    let [main, removed, other] =
        [&trees.main, &removed, &other].map(|tree| trees.folder(tree).display().to_string());
    let two = trees.report(&["--transcripts", &removed, "--transcripts", &other]);
    assert_eq!(kind(&two, "transcript")["sessions"], 2);
    assert_eq!(two.get("checkout"), None);
    let all = trees.report(&[
        "--checkout",
        "site.example",
        "--transcripts",
        &removed,
        "--transcripts",
        &main,
    ]);
    assert_eq!(kind(&all, "transcript")["sessions"], 2);
}

#[test]
fn worktrees_of_a_bare_repository_are_read_without_a_main_checkout() {
    let trees = Worktrees::new();
    let bare = trees.root.join("bare.git");
    let tree = trees.root.join("tree");
    trees.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    trees.git(&[
        "-C",
        bare.to_str().unwrap(),
        "worktree",
        "add",
        "-q",
        "--detach",
        tree.to_str().unwrap(),
    ]);
    trees.session_in(&tree);
    let report = trees.report(&["--checkout", "tree"]);
    assert_eq!(
        report["checkout"],
        json!({
            "read": [trees.read(&tree)],
            "worktrees_without_transcripts": [],
            "worktrees_in_the_state_dir": [],
        })
    );
}

#[test]
fn a_checkout_with_no_transcripts_is_read_with_the_folders_named_beside_it() {
    let trees = Worktrees::new();
    let linked = trees.linked("linked");
    let moved_from = trees.root.join("moved-from");
    trees.session_in(&moved_from);
    let folder = trees.folder(&moved_from).display().to_string();
    let asked = ["--checkout", "site.example", "--transcripts", &folder];
    let report = trees.report(&asked);
    assert_eq!(kind(&report, "transcript")["sessions"], 1);
    assert_eq!(
        report["checkout"],
        json!({
            "read": [],
            "worktrees_without_transcripts": [trees.main, linked],
            "worktrees_in_the_state_dir": [],
        })
    );
    let text = String::from_utf8(trees.run(&asked).stdout).unwrap();
    assert!(
        text.starts_with("no transcript folder of the checkout or its worktrees was found\n"),
        "{text}"
    );
    assert!(text.contains(linked.to_str().unwrap()), "{text}");
}

#[test]
fn a_main_checkout_git_does_not_record_is_said_to_be_unread_and_its_store_is_no_worktree() {
    for store in ["store/site.git", "store/.git"] {
        let trees = Worktrees::with_its_git_dir_at(store);
        let linked = trees.linked("linked");
        let refused = trees.run(&["--checkout", "linked"]);
        assert!(!refused.status.success(), "{store}");
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(said.contains("name the main checkout"), "{store}: {said}");
        trees.session_in(&trees.main);
        trees.session_in(&linked);
        let report = trees.report(&["--checkout", "linked"]);
        assert_eq!(
            report["checkout"],
            json!({
                "read": [trees.read(&linked)],
                "worktrees_without_transcripts": [],
                "worktrees_in_the_state_dir": [],
                "main_checkout_not_recorded_in": trees.root.join(store),
            }),
            "{store}"
        );
        let text = String::from_utf8(trees.run(&["--checkout", "linked"]).stdout).unwrap();
        assert!(
            text.contains("name the main checkout with --checkout DIR"),
            "{store}: {text}"
        );
        let from_main = trees.report(&["--checkout", "site.example"]);
        assert_eq!(
            from_main["checkout"],
            json!({
                "read": [trees.read(&trees.main), trees.read(&linked)],
                "worktrees_without_transcripts": [],
                "worktrees_in_the_state_dir": [],
            }),
            "{store}"
        );
    }
}

#[test]
fn a_main_checkout_git_does_not_record_is_found_from_the_state_directory_around_a_work_tree() {
    let trees = Worktrees::with_its_git_dir_at("store/site.git");
    let linked = trees.linked("linked");
    let lanes = trees.linked("site.example/.wf/work/unit-1-a1");
    for tree in [&trees.main, &linked, &lanes] {
        trees.session_in(tree);
    }
    let report = trees.report(&["--checkout", "linked"]);
    assert_eq!(
        report["checkout"],
        json!({
            "read": [trees.read(&trees.main), trees.read(&linked)],
            "worktrees_without_transcripts": [],
            "worktrees_in_the_state_dir": [lanes],
        })
    );
    assert_eq!(kind(&report, "transcript")["sessions"], 2);
}

fn pull_request_of(repository: &str) -> Value {
    json!({"type": "pr-link", "prNumber": 7, "prRepository": repository})
}

fn made_from(checkout: &Path) -> Value {
    json!({"type": "worktree-state", "worktreeSession": {"originalCwd": checkout}})
}

impl Worktrees {
    fn on_github(self) -> Worktrees {
        self.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:owner/site.example.git",
        ]);
        self.session_in(&self.main);
        self
    }

    fn session_that_ran_in(&self, directory: &Path, marks: &[Value]) {
        let folder = self.folder(directory);
        std::fs::create_dir_all(&folder).unwrap();
        let mut call: Value =
            serde_json::from_str(&line("", bash("git status")).written()).unwrap();
        call["cwd"] = json!(directory);
        let lines: String = std::iter::once(&call)
            .chain(marks)
            .map(|line| format!("{line}\n"))
            .collect();
        std::fs::write(folder.join("one.jsonl"), lines).unwrap();
    }

    fn found(&self, removed: &Path, mark: &Value) -> Value {
        let mut found = self.read(removed);
        found["removed_and_found_by"] = mark.clone();
        found
    }
}

#[test]
fn a_removed_worktree_is_read_by_a_mark_of_this_repository_and_the_report_says_which() {
    let trees = Worktrees::new().on_github();
    let by_link = trees.linked("by-link");
    let by_checkout = trees.linked("by-checkout");
    let made_in_linked = trees.linked("made-in-linked");
    let linked = trees.linked("linked");
    trees.session_that_ran_in(&by_link, &[pull_request_of("Owner/Site.Example")]);
    trees.session_that_ran_in(&by_checkout, &[made_from(&trees.main)]);
    trees.session_that_ran_in(&made_in_linked, &[made_from(&linked)]);
    for tree in [&by_link, &by_checkout, &made_in_linked] {
        trees.git(&["worktree", "remove", "--force", tree.to_str().unwrap()]);
    }
    let report = trees.report(&["--checkout", "site.example"]);
    assert_eq!(kind(&report, "transcript")["sessions"], 4);
    assert_eq!(
        report["checkout"],
        json!({
            "read": [
                trees.read(&trees.main),
                trees.found(&by_checkout, &json!({"original_checkout": trees.main})),
                trees.found(&by_link, &json!({"pull_request": "owner/site.example#7"})),
                trees.found(&made_in_linked, &json!({"original_checkout": linked})),
            ],
            "worktrees_without_transcripts": [linked],
            "worktrees_in_the_state_dir": [],
        })
    );
    let text = String::from_utf8(trees.run(&["--checkout", "site.example"]).stdout).unwrap();
    assert!(
        text.contains("since removed, found by its pull request owner/site.example#7"),
        "{text}"
    );
    assert!(
        text.contains("since removed, found by the checkout it was made from"),
        "{text}"
    );
}

#[test]
fn a_removed_worktree_of_another_repository_is_not_read_for_its_folders_name() {
    let trees = Worktrees::new().on_github();
    let other = trees.root.join("other");
    std::fs::create_dir(&other).unwrap();
    trees.git(&["init", "-q", other.to_str().unwrap()]);
    let linked_elsewhere = trees.root.join("site.example-fork/tree");
    let made_elsewhere = trees.root.join("site.example-tools");
    trees.session_that_ran_in(&linked_elsewhere, &[pull_request_of("owner/other")]);
    trees.session_that_ran_in(&made_elsewhere, &[made_from(&other)]);
    let report = trees.report(&["--checkout", "site.example"]);
    assert_eq!(kind(&report, "transcript")["sessions"], 1);
    assert_eq!(report["checkout"]["read"], json!([trees.read(&trees.main)]));
    assert_eq!(report["checkout"].get("may_belong_here"), None);
    let left_out = &report["checkout"]["removed_of_another_repository"];
    assert_eq!(
        left_out,
        &json!([trees.read(&linked_elsewhere), trees.read(&made_elsewhere)])
    );
}

#[test]
fn a_folder_with_no_mark_may_belong_here_until_the_option_that_reads_it_names_it() {
    let trees = Worktrees::new().on_github();
    let unmarked = trees.root.join("unmarked");
    let still_there = trees.root.join("still-there");
    std::fs::create_dir(&still_there).unwrap();
    trees.session_that_ran_in(&unmarked, &[]);
    trees.session_that_ran_in(&still_there, &[pull_request_of("owner/site.example")]);
    let checkout = ["--checkout", "site.example"];
    let report = trees.report(&checkout);
    assert_eq!(kind(&report, "transcript")["sessions"], 1);
    assert_eq!(
        report["checkout"]["may_belong_here"],
        json!([trees.read(&unmarked)])
    );
    let text = String::from_utf8(trees.run(&checkout).stdout).unwrap();
    assert!(text.contains("may belong here: 1, "), "{text}");
    assert!(text.contains("--transcripts DIR"), "{text}");
    let folder = trees.folder(&unmarked).display().to_string();
    let named = trees.report(&["--checkout", "site.example", "--transcripts", &folder]);
    assert_eq!(kind(&named, "transcript")["sessions"], 2);
    assert_eq!(named["checkout"].get("may_belong_here"), None);
}

#[test]
fn a_lanes_work_tree_stays_left_out_after_it_was_removed() {
    let trees = Worktrees::new().on_github();
    let by_default = trees.root.join("site.example/.wf/work/unit-1-a1");
    let named = trees.root.join("state/work/unit-2-a1");
    for tree in [&by_default, &named] {
        trees.session_that_ran_in(tree, &[pull_request_of("owner/site.example")]);
    }
    std::fs::create_dir(trees.root.join("state")).unwrap();
    std::os::unix::fs::symlink("state", trees.root.join("state-link")).unwrap();
    for state_dir in ["state", "state-link"] {
        let report = trees.report(&["--checkout", "site.example", "--state-dir", state_dir]);
        assert_eq!(kind(&report, "transcript")["sessions"], 1, "{state_dir}");
        assert_eq!(report["checkout"]["removed_in_a_state_dir"], 2);
    }
    let without = trees.report(&["--checkout", "site.example"]);
    assert_eq!(without["checkout"]["removed_in_a_state_dir"], 1);
}
