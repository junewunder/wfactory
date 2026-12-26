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
    for of_every_session in ["gone", "got", "only_named"] {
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
    let checked = asked(&["check", "--instructions"]);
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
            began: now() - wf::SignedDuration::from_hours(BEGAN_HOURS_AGO),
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

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn log_one_a_minute(&self, events: &[Value]) {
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
        for (minute, event) in (1..).zip(events) {
            let mut fields = event.clone();
            let name = fields["event"].take();
            let at = self.began + wf::SignedDuration::from_mins(minute);
            let changed = log
                .execute(
                    "UPDATE event SET at = ?1, name = ?2, fields = ?3 WHERE id = ?4",
                    rusqlite::params![
                        at.as_microsecond(),
                        name.as_str().unwrap(),
                        fields.to_string(),
                        minute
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
        let called = calls.iter().map(|(minute, tool, input)| {
            let content = json!([{"type": "tool_use", "id": "c", "name": tool, "input": input}]);
            let message = json!({
                "id": "r", "model": "m", "stop_reason": "tool_use", "content": content,
            });
            line(*minute, json!({"type": "assistant", "message": message}))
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
