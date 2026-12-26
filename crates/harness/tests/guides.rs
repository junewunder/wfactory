#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{answers, git, succeeds, wfactory};
use wf::{ToolCall, Transcript, Value, json};

const NAME: &str = "machine-first";
const CUE: &str = "This assignment may add or change a component with states.";
const APPS_FILES: &str = "claude";
const CAT: &str = "cat .wf-gathered/machine-first.md";

fn log(events: impl FnOnce()) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    let (layer, _guard) = logdb::open(&wf::log_path(state.path()), "fixture".into(), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, events);
    state
}

fn offer(unit: i64, attempt: u32, guides: &str) {
    tracing::info!(name: "arm.given", unit, attempt, guides, "arm.given");
}

fn session(unit: i64, attempt: u32, job: i64, calls: &[(&str, &str)]) {
    let tools = calls
        .iter()
        .map(|&(name, input)| ToolCall {
            name: name.into(),
            input: input.into(),
            ..ToolCall::default()
        })
        .collect();
    lane::log_session_ended(&lane::SessionEnded {
        unit: wf::UnitId(unit),
        attempt,
        effect: job,
        job: wf::JobId(job),
        workspace: Path::new("/work"),
        submit_command: &[],
        said: &lane::Said::Silent,
        transcript: &Transcript {
            tools,
            ..Default::default()
        },
    });
}

fn deliver(session: &str) {
    tracing::info!(name: "guide.delivered", unit = 3, attempt = 1, session, guide = NAME, "guide.delivered");
}

fn used(state: &Path, args: &[&str]) -> Command {
    let mut command = wfactory(state);
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("WF_STATE_DIR", state)
        .env("CLAUDE_CONFIG_DIR", state.join(APPS_FILES))
        .args(["guides", "used"])
        .args(args);
    command
}

fn guide(report: &Value) -> &Value {
    report["guides"]
        .as_array()
        .unwrap()
        .iter()
        .find(|guide| guide["name"] == NAME)
        .unwrap()
}

fn as_an_arm_offered_it(report: &Value) -> Value {
    let mut row = guide(report).clone();
    let fields = row.as_object_mut().unwrap();
    for of_every_session in ["gone", "got", "only_named", "effect"] {
        assert!(fields.remove(of_every_session).is_some());
    }
    row
}

#[test]
fn each_attempt_counts_once_and_only_a_read_of_the_gathered_guide_opens_it() {
    let state = log(|| {
        offer(1, 1, NAME);
        offer(1, 1, NAME);
        session(
            1,
            1,
            10,
            &[(
                "Read",
                r#"{"file_path":"/work/.wf-gathered/machine-first.md"}"#,
            )],
        );
        offer(1, 2, "other,machine-first");
        session(
            1,
            2,
            11,
            &[(
                "Bash",
                "pwd && cat './.wf-gathered/machine-first.md' | head",
            )],
        );
        session(1, 2, 12, &[("Bash", CAT)]);
        offer(2, 1, NAME);
        session(
            2,
            1,
            13,
            &[
                ("Bash", "rg machine-first crates"),
                ("Bash", "echo .wf-gathered/machine-first.md"),
                ("Bash", "cat .wf-gathered/machine-first.md.bak"),
                (
                    "Read",
                    r#"{"file_path":"/elsewhere/.wf-gathered/machine-first.md"}"#,
                ),
            ],
        );
        tracing::debug!(
            name: "review.tool",
            unit = 2,
            attempt = 1,
            job = 15,
            n = 0,
            tool = "Bash",
            input = CAT,
            "review.tool"
        );
        offer(3, 1, "");
        session(3, 1, 14, &[("Bash", CAT)]);
        deliver("first");
        deliver("second");
    });
    let report = answers(used(state.path(), &["--since", "7d", "--json"]));
    assert_eq!(
        as_an_arm_offered_it(&report),
        json!({
            "name": NAME, "cue": CUE, "offered": 3, "opened": 2, "delivered": 2,
            "attempts": [
                {"unit": 1, "attempt": 1, "opened": true},
                {"unit": 1, "attempt": 2, "opened": true},
                {"unit": 2, "attempt": 1, "opened": false},
            ]
        })
    );
    let shown = String::from_utf8(succeeds(used(state.path(), &[])).stdout).unwrap();
    assert!(
        shown.contains(&format!(
            "{CUE} ({NAME})\n  3 offered, 2 opened, 2 delivered"
        )),
        "{shown}"
    );
    assert!(
        shown.contains("unit 2, attempt 1  no read logged"),
        "{shown}"
    );
}

#[test]
fn a_shell_script_opens_a_guide_only_when_a_command_reads_it() {
    let cases = [
        ("/usr/bin/zsh -lc 'cat .wf-gathered/machine-first.md'", true),
        (
            r#"bash -c "cat AGENTS.md && cat /work/.wf-gathered/machine-first.md | head""#,
            true,
        ),
        ("sh -c 'cat .wf-gathered/machine-first.md'", true),
        ("/usr/bin/zsh -lc 'rg machine-first crates'", false),
        (
            "sh -c 'echo done' 'cat .wf-gathered/machine-first.md'",
            false,
        ),
        ("other -c 'cat .wf-gathered/machine-first.md'", false),
    ];
    let state = log(|| {
        for (unit, (command, _)) in (1..).zip(cases) {
            offer(unit, 1, NAME);
            session(unit, 1, unit, &[("Bash", command)]);
        }
    });
    let report = answers(used(state.path(), &["--json"]));
    let row = guide(&report);
    for (index, (command, opened)) in cases.into_iter().enumerate() {
        assert_eq!(
            row["attempts"][index]["opened"], opened,
            "check the shell's script argument for a read of the gathered guide in {command}"
        );
    }
    assert_eq!(row["opened"], 3);
}

#[test]
fn the_hook_can_deliver_a_guide_without_an_offer() {
    let state = log(|| {
        offer(3, 1, "");
        deliver("first");
    });
    let report = answers(used(state.path(), &["--json"]));
    let row = guide(&report);
    assert_eq!(row["offered"], 0);
    assert_eq!(row["opened"], 0);
    assert_eq!(row["delivered"], 1);
}

#[test]
fn a_guide_without_an_offer_in_the_window_is_still_listed() {
    let state = log(|| {
        offer(1, 1, NAME);
        session(1, 1, 10, &[("Bash", CAT)]);
        deliver("first");
    });
    rusqlite::Connection::open(wf::log_path(state.path()))
        .unwrap()
        .execute(
            "UPDATE event SET at = 0 WHERE name IN ('arm.given', 'guide.delivered')",
            [],
        )
        .unwrap();
    let recent = answers(used(state.path(), &["--since", "2h", "--json"]));
    assert_eq!(
        as_an_arm_offered_it(&recent),
        json!({
            "name": NAME, "cue": CUE, "offered": 0, "opened": 0, "delivered": 0, "attempts": []
        })
    );
    let all = answers(used(state.path(), &["--json"]));
    assert_eq!(guide(&all)["opened"], 1);
    assert_eq!(guide(&all)["delivered"], 1);
}

#[test]
fn a_guide_only_the_log_names_is_shown_without_a_cue_and_from_any_folder() {
    let state = log(|| {
        offer(1, 1, "gone");
        deliver("first");
    });
    let mut elsewhere = used(state.path(), &["--json"]);
    elsewhere.current_dir(state.path());
    let report = answers(elsewhere);
    let rows = report["guides"].as_array().unwrap();
    let shown: Vec<_> = rows
        .iter()
        .map(|row| json!([row["name"], row["cue"], row["offered"], row["delivered"]]))
        .collect();
    assert_eq!(
        shown,
        [json!(["gone", null, 1, 0]), json!([NAME, null, 0, 1])]
    );
}

#[test]
fn this_repos_guides_are_listed_and_checked() {
    let state = tempfile::tempdir().unwrap();
    let asked = |args: &[&str]| {
        let mut command = wfactory(state.path());
        command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("WF_STATE_DIR", state.path())
            .arg("guides")
            .args(args)
            .arg("--json");
        answers(command)
    };
    let listed = asked(&["list"]);
    let listed = listed["guides"].as_array().unwrap();
    let machine_first = listed
        .iter()
        .find(|guide| guide["file"] == "guides/machine-first.md")
        .unwrap();
    assert_eq!(machine_first["guide"]["cue"], CUE);
    let checked = asked(&["check", "--instructions", "--run"]);
    assert_eq!(checked["guides"], listed.len(), "{checked}");
}

#[test]
fn this_repos_guides_leave_through_the_list_its_gate_already_asks_for() {
    let state = tempfile::tempdir().unwrap();
    let mut retire = wfactory(state.path());
    retire
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("WF_STATE_DIR", state.path())
        .args(["guides", "retire", "no-such-guide", "--because", "Tried."]);
    let refused = retire.output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("RETIRED in crates/harness/src/retired.rs"),
        "{said}"
    );
}

const WRITTEN: &str = "greet";
const REMOVED: &str = "part";
const BEGAN_HOURS_AGO: i64 = 48;
const RUN_CHECK: &str = "mcp__wf__run_check";
const CHECK_PASSED: &str = "the check tests passed. Full output for job 3 is kept.";

#[allow(clippy::disallowed_methods)]
fn now() -> wf::Timestamp {
    wf::Timestamp::now()
}

struct Checkout {
    dir: tempfile::TempDir,
    began: wf::Timestamp,
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            began: wf::Timestamp::from_second(now().as_second()).unwrap()
                - wf::SignedDuration::from_hours(BEGAN_HOURS_AGO),
        };
        git(&checkout.root(), &["init", "-q", "-b", "main"]);
        std::fs::create_dir(checkout.root().join("guides")).unwrap();
        for (name, cue) in [(WRITTEN, "This greets."), ("unused", "Nothing does this.")] {
            std::fs::write(
                checkout.root().join(format!("guides/{name}.md")),
                format!("+++\ncue = \"{cue}\"\npaths = [\"src/**\"]\n+++\nBe kind.\n"),
            )
            .unwrap();
        }
        checkout
    }

    fn measures(&self, measure: &str) {
        std::fs::write(
            self.root().join(format!("guides/{WRITTEN}.md")),
            format!(
                "+++\ncue = \"This greets.\"\npaths = [\"src/**\"]\n{measure}\n+++\nBe kind.\n"
            ),
        )
        .unwrap();
    }

    fn edits_then(&self, session: &str, minute: i64, then: &[&str]) {
        self.runs_and_edits_then(session, minute, "ls", then);
    }

    fn runs_and_edits_then(&self, session: &str, minute: i64, first: &str, then: &[&str]) {
        let edit = json!({"file_path": self.root().join("src/a.rs")});
        let mut calls = vec![runs(minute - 1, first), (minute, "Edit", edit)];
        calls.extend(
            (minute + 1..)
                .zip(then)
                .map(|(at, command)| runs(at, command)),
        );
        self.writes_transcript(session, &calls);
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn log_one_a_minute(&self, events: &[Value]) {
        let events: Vec<(i64, Value)> = (1..).zip(events.iter().cloned()).collect();
        self.log_at_minutes(&events);
    }

    fn log_at_minutes(&self, events: &[(i64, Value)]) {
        std::fs::create_dir_all(self.state()).unwrap();
        let path = wf::log_path(&self.state());
        let (layer, guard) =
            logdb::open(&path, "fixture".into(), |error| panic!("{error}")).unwrap();
        test_log::captured_by(layer, || {
            for _ in events {
                tracing::info!(name: "guide.delivered", "guide.delivered");
            }
        });
        drop(guard);
        let log = rusqlite::Connection::open(&path).unwrap();
        for (id, (minute, event)) in (1_i64..).zip(events) {
            let mut fields = event.clone();
            let name = fields["event"].take();
            let at = self.began + wf::SignedDuration::from_mins(*minute);
            let changed = log
                .execute(
                    "UPDATE event SET at = ?1, name = ?2, fields = ?3 WHERE id = ?4",
                    rusqlite::params![
                        at.as_microsecond(),
                        name.as_str().unwrap(),
                        fields.to_string(),
                        id
                    ],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }
    }

    fn writes_transcript(&self, file: &str, calls: &[(i64, &str, Value)]) {
        self.writes_transcript_of(&self.root(), file, calls);
    }

    fn writes_transcript_of(&self, worked_in: &Path, file: &str, calls: &[(i64, &str, Value)]) {
        let is_a_subagents = file.contains("subagents");
        let session = file;
        let file = self
            .state()
            .join(APPS_FILES)
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(worked_in))
            .join(format!("{file}.jsonl"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line = |minute: i64, mut line: Value| {
            let at = self.began + wf::SignedDuration::from_mins(minute);
            line["timestamp"] = json!(at.to_string());
            line["uuid"] = json!(format!("at-{minute}"));
            line["sessionId"] = json!("a-session");
            line["cwd"] = json!(worked_in);
            line["isSidechain"] = json!(is_a_subagents);
            format!("{line}\n")
        };
        let began = json!({"type": "user", "message": {"content": "Go on."}});
        let called = calls.iter().flat_map(|(minute, tool, input)| {
            let id = format!("{session}-{minute}");
            let content = json!([{"type": "tool_use", "id": id, "name": tool, "input": input}]);
            let message = json!({
                "id": "r", "model": "m", "stop_reason": "tool_use", "content": content,
            });
            let said = if *tool == RUN_CHECK {
                CHECK_PASSED
            } else {
                "Done."
            };
            let result = json!([{"type": "tool_result", "tool_use_id": id, "content": said}]);
            [
                line(*minute, json!({"type": "assistant", "message": message})),
                line(
                    *minute,
                    json!({"type": "user", "message": {"content": result}}),
                ),
            ]
        });
        let lines: String = std::iter::once(line(0, began)).chain(called).collect();
        std::fs::write(&file, lines).unwrap();
    }

    fn used(&self, args: &[&str]) -> Command {
        let mut command = used(&self.state(), args);
        command.current_dir(self.root());
        command
    }

    fn shows(&self) -> String {
        String::from_utf8(succeeds(self.used(&[])).stdout).unwrap()
    }

    fn reports(&self, name: &str, args: &[&str]) -> Value {
        let report = answers(self.used(&[args, &["--json"]].concat()));
        let rows = report["guides"].as_array().unwrap();
        rows.iter()
            .find(|guide| guide["name"] == name)
            .unwrap()
            .clone()
    }
}

fn runs(minute: i64, command: &str) -> (i64, &'static str, Value) {
    (minute, "Bash", json!({"command": command}))
}

fn given(session: &str, guide: &str, more: Value) -> Value {
    told("guide.delivered", session, guide, more)
}

fn only_named(session: &str, more: Value) -> Value {
    told("guide.held_back", session, WRITTEN, more)
}

fn told(event: &str, session: &str, guide: &str, mut more: Value) -> Value {
    more["event"] = json!(event);
    more["session"] = json!(session);
    more["guide"] = json!(guide);
    more
}

fn each_of(sessions: &Value, shown: impl Fn(&Value) -> Value) -> Vec<Value> {
    let each = sessions["each"].as_array().unwrap();
    each.iter().map(shown).collect()
}

#[test]
fn two_sessions_of_lanes_and_three_opened_ones_are_five_each_with_its_cue() {
    let checkout = Checkout::new();
    let in_a_lane = json!({"unit": 1, "attempt": 1, "cue": "paths", "path": "src/a.rs"});
    checkout.log_one_a_minute(&[
        given("lane-1", WRITTEN, in_a_lane),
        given(
            "lane-2",
            WRITTEN,
            json!({"unit": 2, "attempt": 3, "failed": "gate"}),
        ),
        given("typed", WRITTEN, json!({"words": "say hello"})),
        given("asked", WRITTEN, json!({"cue": "question"})),
        given(
            "stopped",
            WRITTEN,
            json!({"cue": "finished", "path": "src/b.rs"}),
        ),
        given("typed", REMOVED, json!({"command": "git push"})),
    ]);
    let calls = [1, 2, 4].map(|minute| (minute, "Bash", json!({"command": "ls"})));
    checkout.writes_transcript("typed", &calls);
    let row = checkout.reports(WRITTEN, &[]);
    let got = &row["got"];
    assert_eq!(
        json!([got["sessions"], got["of_lanes"], got["people_opened"]]),
        json!([5, 2, 3])
    );
    let brought = |it: &Value| {
        let moment = &it["moments"][0];
        json!([
            it["session"],
            it["lane"]["unit"],
            moment["cue"],
            moment["by"]
        ])
    };
    assert_eq!(
        each_of(got, brought),
        [
            json!(["asked", null, "question", null]),
            json!(["lane-1", 1, "paths", "src/a.rs"]),
            json!(["lane-2", 2, "failed", "gate"]),
            json!(["stopped", null, "finished", "src/b.rs"]),
            json!(["typed", null, "words", "say hello"]),
        ]
    );
    let how_far = |it: &Value| {
        let moment = &it["moments"][0];
        json!([moment["seconds_in"], moment["calls_before"]])
    };
    let unknown = json!([null, null]);
    assert_eq!(
        each_of(got, how_far),
        [&unknown, &unknown, &unknown, &unknown, &json!([180, 2])].map(Value::clone)
    );
    let shown = checkout.shows();
    for part in [
        "given to 5 sessions: 2 of lanes, 3 people opened",
        "typed (opened)  words: say hello, after 3m and 2 calls",
        "lane-1 (lane, unit 1, attempt 1)  paths: src/a.rs",
        "Nothing does this. (unused)\n  0 offered, 0 opened, 0 delivered\n  came to no session",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

#[test]
fn a_guide_given_again_after_a_compaction_came_to_one_session_twice() {
    let checkout = Checkout::new();
    let first = json!({"unit": 1, "attempt": 1, "path": "src/a.rs"});
    let again = json!({"unit": 1, "attempt": 1, "path": "src/b.rs", "compactions": 1});
    checkout.log_one_a_minute(&[
        json!({"event": "worker.selected", "session": "s", "unit": 1, "attempt": 1}),
        given("s", WRITTEN, first),
        given("s", WRITTEN, again),
    ]);
    let row = checkout.reports(WRITTEN, &[]);
    assert_eq!(
        json!([row["delivered"], row["got"]["sessions"]]),
        json!([2, 1])
    );
    let moments = &row["got"]["each"][0]["moments"];
    assert_eq!(
        json!([moments[0]["seconds_in"], moments[1]["seconds_in"]]),
        json!([60, 120]),
        "without a transcript the log says when a lane's session began"
    );
}

#[test]
fn a_deleted_guide_keeps_its_numbers_and_is_marked_as_gone() {
    let checkout = Checkout::new();
    checkout.log_one_a_minute(&[
        given("s", REMOVED, json!({"path": "src/a.rs"})),
        given("s", "broken", json!({"path": "src/a.rs"})),
    ]);
    std::fs::write(checkout.root().join("guides/broken.md"), "no front").unwrap();
    let row = checkout.reports(REMOVED, &[]);
    assert_eq!(
        json!([row["gone"], row["cue"], row["got"]["sessions"]]),
        json!([true, null, 1])
    );
    for still_there in [WRITTEN, "broken"] {
        let row = checkout.reports(still_there, &[]);
        assert_eq!(row["gone"], false, "{still_there}");
    }
    let shown = checkout.shows();
    let marked = "Gone: its file is no longer in this checkout. (part)";
    assert!(shown.contains(marked), "{shown}");
}

#[test]
fn a_named_guide_is_opened_only_by_a_later_read_of_the_agent_that_was_told() {
    const FILE: &str = "guides/greet.md";
    let checkout = Checkout::new();
    let named = |session: &str| only_named(session, json!({"path": "src/a.rs", "file": FILE}));
    let to_a_subagent = |session: &str| {
        let mut named = named(session);
        named["subagent"] = json!("a1");
        named
    };
    let mut of_a_lane = named("lane");
    of_a_lane["unit"] = json!(3);
    of_a_lane["attempt"] = json!(1);
    checkout.log_one_a_minute(&[
        json!({"event": "worker.selected", "session": "lane", "unit": 3, "attempt": 1, "job": 7}),
        named("before"),
        named("after"),
        named("in-the-shell"),
        named("another-file"),
        to_a_subagent("parent-reads"),
        to_a_subagent("subagent-reads"),
        named("no-transcript"),
        of_a_lane,
        named("later-given"),
        given("later-given", WRITTEN, json!({"path": "src/b.rs"})),
    ]);
    let read = |minute: i64| {
        let file = checkout.root().join(FILE);
        (minute, "Read", json!({"file_path": file}))
    };
    let shell = |command: &str| (30, "Bash", json!({"command": command}));
    checkout.writes_transcript("before", &[read(1), shell("echo guides/greet.md")]);
    checkout.writes_transcript("after", &[read(1), read(30)]);
    checkout.writes_transcript("in-the-shell", &[shell("cd guides && cat greet.md | head")]);
    std::fs::create_dir_all(checkout.root().join("web/.git")).unwrap();
    let others = shell("cat web/guides/greet.md guides/greet.md.bak");
    checkout.writes_transcript("another-file", &[others]);
    checkout.writes_transcript("parent-reads", &[read(30)]);
    checkout.writes_transcript("parent-reads/subagents/agent-a1", &[]);
    checkout.writes_transcript("subagent-reads", &[]);
    checkout.writes_transcript("subagent-reads/subagents/agent-a1", &[read(30)]);
    checkout.writes_transcript("later-given", &[read(30)]);
    let work_tree = lane::work_tree(&checkout.state(), wf::UnitId(3), 1);
    let in_its_tree = (30, "Read", json!({"file_path": work_tree.join(FILE)}));
    checkout.writes_transcript_of(&work_tree, "lane", &[in_its_tree]);

    let row = checkout.reports(WRITTEN, &[]);
    let only_named = &row["only_named"];
    assert_eq!(
        each_of(only_named, |it| json!([
            it["session"],
            it["opened_the_file"]
        ])),
        [
            json!(["after", true]),
            json!(["another-file", false]),
            json!(["before", false]),
            json!(["in-the-shell", true]),
            json!(["lane", true]),
            json!(["no-transcript", null]),
            json!(["parent-reads", false]),
            json!(["subagent-reads", true]),
        ]
    );
    let counted = [
        "sessions",
        "of_lanes",
        "people_opened",
        "opened_the_file",
        "unknown_whether_opened",
    ];
    assert_eq!(
        counted.map(|name| only_named[name].clone()),
        [8, 1, 7, 4, 1].map(|count| json!(count))
    );
    assert_eq!(row["got"]["sessions"], 1, "one named first and given later");
}

#[test]
fn since_leaves_out_the_sessions_told_before_it() {
    let checkout = Checkout::new();
    checkout.log_one_a_minute(&[
        given("s", WRITTEN, json!({"path": "src/a.rs"})),
        only_named("t", json!({"path": "src/a.rs"})),
    ]);
    for (since, came) in [("1d", 0), ("7d", 1)] {
        let row = checkout.reports(WRITTEN, &["--since", since]);
        assert_eq!(
            json!([row["got"]["sessions"], row["only_named"]["sessions"]]),
            json!([came, came]),
            "{since}"
        );
        assert_eq!(row["cue"], "This greets.");
    }
}

const MAKES: &str = "followed = { command = \"make check\" }";
const FIRST_GIVEN: i64 = 1000;

fn given_at(minute: i64, session: &str) -> (i64, Value) {
    (minute, given(session, WRITTEN, json!({"path": "src/a.rs"})))
}

fn three_of_ten_before_it(checkout: &Checkout) {
    for nth in 0..10 {
        let after = if nth < 3 { "make check" } else { "ls" };
        checkout.runs_and_edits_then(
            &format!("before-{nth}"),
            10 + nth * 10,
            "make check",
            &[after, "ls"],
        );
    }
}

fn side(side: &Value) -> Value {
    json!([
        side["did"],
        side["sessions"],
        side["ended_within_one_call"],
        side["not_known"]
    ])
}

#[test]
fn only_what_came_after_the_guide_counts_as_following_it_beside_the_same_count_from_before_it() {
    let checkout = Checkout::new();
    checkout.measures(MAKES);
    three_of_ten_before_it(&checkout);
    checkout.edits_then("short-before", 200, &["make check"]);
    checkout.writes_transcript("never-matched", &[1, 2, 3].map(|at| runs(at, "make check")));
    checkout.edits_then("across", FIRST_GIVEN - 1, &["make check", "ls"]);
    let mut events = Vec::new();
    for nth in 0..10 {
        let (session, minute) = (format!("after-{nth}"), FIRST_GIVEN + nth * 10);
        if nth < 8 {
            checkout.edits_then(&session, minute, &["ls", "cd . && make check -k"]);
        } else {
            checkout.runs_and_edits_then(&session, minute, "make check", &["ls", "make", "ls"]);
        }
        events.push(given_at(minute, &session));
    }
    checkout.edits_then("short", 1200, &["make check"]);
    events.extend([given_at(1200, "short"), given_at(1201, "no-transcript")]);
    checkout.log_at_minutes(&events);

    let effect = &checkout.reports(WRITTEN, &[])["effect"];
    assert_eq!(side(&effect["got"]), json!([8, 10, 1, 1]), "{effect}");
    assert_eq!(side(&effect["before"]), json!([3, 10, 1, 0]), "{effect}");
    let comparison = &effect["comparison"];
    assert_eq!(
        json!([comparison["got_percent"], comparison["before_percent"]]),
        json!([80, 30])
    );
    let shown = checkout.shows();
    for part in [
        "followed: command make check",
        "8 of 10 sessions that got it did so afterwards; 1 ended within one call and is left out; 1 is not known",
        "3 of 10 sessions from before it existed",
        "80% with it, 30% before it. Other things changed too",
        "Nothing does this. (unused)\n  0 offered, 0 opened, 0 delivered\n  came to no session\n  not measured",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains("Got and not followed"), "{shown}");
}

#[test]
fn with_fewer_than_ten_sessions_on_a_side_the_counts_stand_without_a_comparison() {
    let checkout = Checkout::new();
    checkout.measures(MAKES);
    three_of_ten_before_it(&checkout);
    let events = [0, 1, 2, 3].map(|nth| {
        let (session, minute) = (format!("after-{nth}"), FIRST_GIVEN + nth * 10);
        checkout.edits_then(&session, minute, &["make check", "ls"]);
        given_at(minute, &session)
    });
    checkout.log_at_minutes(&events);
    let effect = &checkout.reports(WRITTEN, &[])["effect"];
    assert_eq!(side(&effect["got"]), json!([4, 4, 0, 0]));
    assert_eq!(side(&effect["before"]), json!([3, 10, 0, 0]));
    assert_eq!(effect["comparison"], Value::Null);
    let shown = checkout.shows();
    assert!(shown.contains("4 of 4 sessions that got it"), "{shown}");
    assert!(
        shown.contains("too few sessions to compare: each side needs 10"),
        "{shown}"
    );
    assert!(!shown.contains('%'), "{shown}");
}

#[test]
fn a_path_a_check_or_a_command_to_avoid_measures_a_guide_too() {
    let edit = |checkout: &Checkout, file: &str| {
        let input = json!({"file_path": checkout.root().join(file)});
        (FIRST_GIVEN + 1, "Edit", input)
    };
    let check = |name: &str| (FIRST_GIVEN + 1, RUN_CHECK, json!({"check": name}));
    let path = "followed = { path = \"docs/**\" }";
    let passes = "followed = { check = \"tests\" }";
    let avoided = "avoided = { command = \"git stash\" }";
    let checkout = Checkout::new();
    checkout.log_at_minutes(&[given_at(FIRST_GIVEN, "s")]);
    for (measure, call, did) in [
        (path, edit(&checkout, "docs/a.md"), 1),
        (path, runs(FIRST_GIVEN + 1, "echo a > docs/a.md"), 1),
        (path, edit(&checkout, "src/docs/a.md"), 0),
        (passes, check("tests"), 1),
        (passes, check("lints"), 0),
        (avoided, runs(FIRST_GIVEN + 1, "git status"), 1),
        (avoided, runs(FIRST_GIVEN + 1, "git stash pop"), 0),
    ] {
        checkout.measures(measure);
        let called = call.2.to_string();
        let first = runs(FIRST_GIVEN - 1, "git stash");
        checkout.writes_transcript("s", &[first, call, runs(FIRST_GIVEN + 2, "ls")]);
        let effect = &checkout.reports(WRITTEN, &[])["effect"];
        assert_eq!(
            side(&effect["got"]),
            json!([did, 1, 0, 0]),
            "{measure}: {called}"
        );
    }
}

#[test]
fn a_guide_began_with_the_commit_that_added_it_under_whatever_name() {
    let checkout = Checkout::new();
    checkout.measures(MAKES);
    let root = checkout.root();
    let commit = |minute: i64, message: &str| {
        let at = checkout.began + wf::SignedDuration::from_mins(minute);
        let date = format!("--date=@{} +0000", at.as_second());
        git(&root, &["add", "guides"]);
        git(&root, &["commit", "-qm", message, &date]);
    };
    let (now, first) = (
        root.join(format!("guides/{WRITTEN}.md")),
        root.join("guides/first.md"),
    );
    std::fs::rename(&now, &first).unwrap();
    commit(500, "add");
    std::fs::rename(&first, &now).unwrap();
    commit(700, "rename");
    checkout.edits_then("before", 400, &["make check", "ls"]);
    checkout.edits_then("between", 600, &["make check", "ls"]);
    checkout.log_at_minutes(&[given_at(FIRST_GIVEN, "s")]);
    let effect = &checkout.reports(WRITTEN, &[])["effect"];
    assert_eq!(side(&effect["before"]), json!([1, 1, 0, 0]));
}

#[test]
fn a_guide_five_sessions_did_not_follow_is_listed_apart_also_when_lanes_ran_them() {
    let checkout = Checkout::new();
    checkout.measures(MAKES);
    let mut events = Vec::new();
    for nth in 0..5 {
        let (session, minute) = (format!("lane-{nth}"), FIRST_GIVEN + nth * 10);
        let of_unit = json!({"unit": nth, "attempt": 1, "job": nth, "session": session});
        let with = |event: &str, mut more: Value| {
            more["event"] = json!(event);
            for (name, value) in of_unit.as_object().unwrap() {
                more[name] = value.clone();
            }
            more
        };
        let work_tree = lane::work_tree(&checkout.state(), wf::UnitId(nth), 1);
        let calls = [
            runs(minute - 1, "make check"),
            runs(minute + 1, "ls"),
            runs(minute + 2, "ls"),
        ];
        checkout.writes_transcript_of(&work_tree, &session, &calls);
        events.extend([
            (minute - 2, with("worker.selected", json!({}))),
            given_at(minute, &session),
            (
                minute + 5,
                with(
                    "session.tool",
                    json!({"n": 0, "tool": "Bash", "input": "make check"}),
                ),
            ),
        ]);
    }
    let listed = |events: &[(i64, Value)]| {
        let _ = std::fs::remove_file(wf::log_path(&checkout.state()));
        checkout.log_at_minutes(events);
        answers(checkout.used(&["--json"]))["a_check_or_a_guard_should_hold"].clone()
    };
    assert_eq!(listed(&events[..12]), json!([]));
    assert_eq!(
        listed(&events),
        json!([{"guide": WRITTEN, "did_not": 5, "sessions": 5}])
    );
    let shown = checkout.shows();
    assert!(
        shown.ends_with("greet: 5 of 5 sessions did not follow it\n"),
        "{shown}"
    );
}
