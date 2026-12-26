#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::{Connection, params};
use support::github::GitHub;
use support::{answers, git, succeeds, wfactory};
use wf::{SignedDuration, Timestamp, UnitId, Value, json};

const OWNERS: &str = "of-the-owner";
const LANES: &str = "of-a-lane";
const OTHER: &str = "another-of-the-owner";
const NAMED: &str = "0a1b2c3d-0000-4000-8000-000000000001";
const MARK: &str = "xylophone-marmalade";
const OTHERS_MARK: &str = "bassoon-chutney";
const REPORTED: &str = "oboe-pickle";
const PRINTED: &str = "viola-relish";
const EVER: &str = "36500d";
const LANES_JOB: i64 = 70;
const LANES_UNIT: i64 = 1;
const OTHERS_UNIT: i64 = 2;

#[expect(
    clippy::disallowed_methods,
    reason = "facts forget reads the clock, so a refusal of just now is one of its now"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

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
        std::fs::create_dir_all(checkout.state()).unwrap();
        let unit = wf::add_unit(&checkout.state(), "Greet", "", "issue").unwrap();
        assert_eq!(unit, LANES_UNIT);
        checkout
    }

    fn with_everything_kept() -> Checkout {
        let checkout = Checkout::new();
        checkout.write_transcript(&checkout.root(), OWNERS, MARK);
        checkout.write_transcript(&checkout.root(), OTHER, OTHERS_MARK);
        for session in [OWNERS, OTHER] {
            checkout.copy_calls(session);
        }
        checkout.makes_a_call_a_guard_answers(OWNERS, MARK);
        checkout.makes_a_call_a_guard_refuses(OWNERS, MARK);
        checkout.run_the_lanes_session();
        checkout.collect();
        for session in [OWNERS, OTHER] {
            checkout.writes_a_recap(session);
        }
        checkout.finds(MARK);
        checkout.listed();
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn records(&self) -> PathBuf {
        self.state()
            .join(follow_ups::FOLDER)
            .join(follow_ups::RECORDS_FILE)
    }

    fn lanes_output(&self) -> PathBuf {
        jobs::output_in(&self.state().join(lane::JOBS_DIR), jobs::JobId(LANES_JOB))
    }

    fn projects(&self) -> PathBuf {
        self.config.path().join(lane::PROJECTS_DIR)
    }

    fn write_transcript(&self, folder: &Path, session: &str, mark: &str) {
        let folder = self.projects().join(lane::project_dir_name(folder));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join(format!("{session}.jsonl")),
            transcript(session, mark),
        )
        .unwrap();
    }

    fn log(&self, write: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, write);
        drop(guard);
    }

    fn copy_calls(&self, session: &str) {
        self.log(|| {
            lane::OwnersServer {
                state_dir: &self.state(),
                owner_session: "a-server",
                ids: &lane::SessionIds {
                    session: Some(session.to_owned()),
                    thread: None,
                    codex_thread: None,
                    parent: None,
                    t3_home: None,
                    claude_projects: Some(self.projects()),
                },
                session_lock: Ok(()),
                checkout: &self.root(),
                ran: lane::CallsWanted::between(Timestamp::UNIX_EPOCH, Timestamp::MAX),
            }
            .log_its_end();
        });
    }

    fn makes_a_call_a_guard_answers(&self, session: &str, mark: &str) {
        let said = self.is_told_of(session, &format!("git commit --no-verify -m {mark}"));
        assert!(
            said["additionalContext"].is_string(),
            "no guard fired: {said}"
        );
    }

    fn makes_a_call_a_guard_refuses(&self, session: &str, mark: &str) {
        let said = self.is_told_of(session, &format!("cargo xtask check; echo {mark}"));
        let why = said["permissionDecisionReason"].as_str().unwrap();
        assert!(why.contains("guards allow"), "no code in: {why}");
    }

    fn is_told_of(&self, session: &str, command: &str) -> Value {
        let mut hook = wfactory(self.dir.path());
        hook.args(["hook", "claude-code"])
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.state());
        let asked = json!({
            "hook_event_name": "PreToolUse",
            "session_id": session,
            "cwd": self.root(),
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let answer: Value = serde_json::from_slice(&support::told(hook, &asked).stdout).unwrap();
        answer["hookSpecificOutput"].clone()
    }

    fn run_the_lanes_session(&self) {
        let output = self.lanes_output();
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(output, transcript(LANES, MARK)).unwrap();
        self.log(|| {
            lane::log_session_ended(&lane::SessionEnded {
                unit: UnitId(LANES_UNIT),
                attempt: 1,
                effect: 5,
                job: jobs::JobId(LANES_JOB),
                workspace: &self.root(),
                submit_command: &[],
                said: &lane::Said::Cant {
                    why: String::from("no greeting fits"),
                    session: serde_json::from_value(json!({"id": LANES})).unwrap(),
                },
                transcript: &lane::Transcript {
                    provider: String::from("claude"),
                    tools: vec![lane::ToolCall {
                        name: String::from("Bash"),
                        input: format!("echo {MARK}"),
                        ..lane::ToolCall::default()
                    }],
                    ..lane::Transcript::default()
                },
            });
        });
    }

    fn claims_the_unit(&self, holder: &str) {
        let mut store =
            store::Store::open(&self.state().join(wf::DATABASE_FILE), uuid::Uuid::now_v7())
                .unwrap();
        tracker::Tracker::new(&mut store)
            .claim(holder, SignedDuration::from_hours(1), Timestamp::UNIX_EPOCH)
            .unwrap()
            .unwrap();
    }

    fn collect(&self) -> Value {
        let mut command = self.wfactory(&["follow-ups", "collect", "--json", "--transcripts"]);
        command.arg(self.projects());
        answers(command)
    }

    fn writes_a_recap(&self, session: &str) {
        succeeds(self.wfactory(&["sessions", "write", session]));
    }

    fn finds(&self, words: &str) -> Vec<String> {
        let found = answers(self.wfactory(&["facts", "find", words, "--json"]));
        let sessions = found["sessions"].as_array().unwrap();
        let ids = sessions.iter().map(|found| found["session"].as_str());
        ids.map(|id| id.unwrap().to_owned()).collect()
    }

    fn wfactory(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(args)
            .current_dir(self.root())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn forget(&self, args: &[&str]) -> Value {
        let mut command = self.wfactory(&["facts", "forget", "--json"]);
        command.args(args);
        answers(command)
    }

    fn refuses_to_forget(&self, args: &[&str]) -> String {
        let mut command = self.wfactory(&["facts", "forget"]);
        let output = command.args(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn kept(&self) -> Value {
        answers(self.wfactory(&["facts", "kept", "--json"]))
    }

    fn listed(&self) -> Value {
        answers(self.wfactory(&["facts", "list", "--since", EVER, "--json"]))
    }

    fn listed_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.listed()["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|facts| facts["session"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    }

    fn files_with(&self, mark: &str) -> Vec<String> {
        files_with(&self.state(), mark)
    }

    fn units_and_steps(&self) -> Vec<String> {
        let store = Connection::open(self.state().join(wf::DATABASE_FILE)).unwrap();
        ["unit", "transition", "effect", "submission", "job"]
            .into_iter()
            .flat_map(|table| {
                let mut all = store.prepare(&format!("SELECT * FROM {table}")).unwrap();
                let width = all.column_count();
                all.query_map([], |row| {
                    (0..width)
                        .map(|column| Ok(format!("{:?}", row.get_ref(column)?)))
                        .collect::<Result<Vec<_>, _>>()
                        .map(|row| format!("{table}: {}", row.join(", ")))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
            })
            .collect()
    }
}

fn files_with(folder: &Path, mark: &str) -> Vec<String> {
    let output = Command::new("grep")
        .args(["-rlaF", mark, "."])
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut found: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|path| path.trim_start_matches("./").to_owned())
        .collect();
    found.sort();
    found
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

fn transcript(session: &str, mark: &str) -> String {
    let typed = |text: String| json!({"type": "user", "message": {"content": text}});
    [
        typed(format!("add a greeting for {mark}")),
        json!({"type": "assistant", "message": {
            "id": "r1", "model": "a-model", "stop_reason": "tool_use",
            "content": [{
                "type": "tool_use", "id": "c1", "name": "Bash",
                "input": {"command": format!("echo {mark}")}
            }]
        }}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "c1", "is_error": false, "content": mark}
        ]}}),
        typed(format!("no, spell it {mark}")),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, mut line)| {
        line["uuid"] = json!(format!("{session}-{n}"));
        line["sessionId"] = json!(session);
        line["entrypoint"] = json!("cli");
        line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
        format!("{line}\n")
    })
    .collect()
}

#[test]
fn a_forgotten_sessions_words_are_in_no_file_and_nothing_brings_them_back_from_its_transcript() {
    let checkout = Checkout::with_everything_kept();
    let log = wf::log_path(&checkout.state());
    let another_process = Connection::open(&log).unwrap();
    another_process
        .query_row("SELECT count(*) FROM event", [], |row| row.get::<_, i64>(0))
        .unwrap();
    let places = checkout.kept();
    let paths: Vec<&str> = places["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|place| place["path"].as_str().unwrap())
        .collect();
    let before = checkout.files_with(MARK);
    for file in [
        "follow-ups/records.jsonl",
        "jobs/70.out",
        "search-index/of-the-owner.json",
    ] {
        assert!(before.contains(&String::from(file)), "{before:?}");
    }
    assert!(before.iter().any(|file| file.starts_with("log.db")));
    for file in &before {
        let at = checkout.state().join(file.trim_end_matches("-wal"));
        assert!(
            paths.iter().any(|path| at.starts_with(path)),
            "{file} holds words of a session, and facts kept does not list it: add its facts::Place"
        );
    }

    let facts_of = |session: &str| {
        let folder = checkout.state().join(facts::SESSION_FACTS.path);
        folder.join(format!("{session}.json"))
    };
    assert!(facts_of(OWNERS).exists());

    let forgot = checkout.forget(&["--session", OWNERS, "--session", LANES]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    assert!(
        log.with_extension("db-wal").exists(),
        "the test looks in it"
    );
    assert_eq!(forgot["sessions"], json!([LANES, OWNERS]));
    assert_eq!(
        forgot["transcripts_not_deleted"].as_array().unwrap().len(),
        1
    );
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());
    assert_eq!(checkout.listed_ids(), [OTHER]);
    assert_eq!(checkout.listed()["left_out_on_request"], 2);
    assert!(!facts_of(OWNERS).exists() && facts_of(OTHER).exists());
    let on_disk = files_under(&checkout.projects());
    assert_eq!(on_disk.len(), 2, "the agent app keeps its own: {on_disk:?}");

    checkout.copy_calls(OWNERS);
    checkout.makes_a_call_a_guard_answers(OWNERS, MARK);
    checkout.makes_a_call_a_guard_refuses(OWNERS, MARK);
    assert_eq!(checkout.finds(MARK), [""; 0]);
    assert_eq!(checkout.finds(OTHERS_MARK), [OTHER]);
    let collected = checkout.collect();

    assert_eq!(
        (&collected["added"], &collected["left_out_on_request"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(checkout.files_with(MARK), [""; 0]);
    let output = checkout
        .wfactory(&["facts", "show", OWNERS])
        .output()
        .unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("forgotten on request"), "{said}");
}

#[test]
fn a_session_that_holds_a_unit_is_refused_and_everything_of_it_and_the_store_stays() {
    let checkout = Checkout::with_everything_kept();
    checkout.claims_the_unit(&format!("{}{OWNERS}", lane::CLAUDE_HOLDER_PREFIX));
    let (kept, stored) = (checkout.kept(), checkout.units_and_steps());
    for session in [OWNERS, LANES] {
        let refused = checkout.refuses_to_forget(&["--session", OTHER, "--session", session]);
        for named in [session, "holds unit 1", "Greet"] {
            assert!(refused.contains(named), "no {named} in: {refused}");
        }
    }
    assert_eq!(checkout.kept(), kept);

    let forgot = checkout.forget(&["--all"]);

    assert_eq!(forgot["sessions"], json!([OTHER]));
    let left: Vec<&Value> = forgot["left_alone"]
        .as_array()
        .unwrap()
        .iter()
        .map(|left| &left["session"])
        .collect();
    assert_eq!(left, [LANES, OWNERS]);
    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
    assert!(checkout.lanes_output().exists());
    assert_eq!(checkout.units_and_steps(), stored);
}

#[test]
fn a_run_that_was_cut_off_is_finished_by_the_next_whatever_it_is_asked() {
    let checkout = Checkout::with_everything_kept();
    lane::Forgetting::begin(&checkout.state())
        .unwrap()
        .forget([OWNERS, LANES], Timestamp::UNIX_EPOCH)
        .unwrap();
    let written_in_part = checkout.records().with_extension("partial");
    std::fs::copy(checkout.records(), &written_in_part).unwrap();
    let log = Connection::open(wf::log_path(&checkout.state())).unwrap();
    log.execute(
        "DELETE FROM event WHERE name IN ('owner_session.tool', 'session.tool', 'guard.fired')
           AND instr(fields, ?1) > 0",
        [MARK],
    )
    .unwrap();
    log.pragma_update(None, "application_id", logdb::STILL_TO_BE_WRITTEN_ANEW)
        .unwrap();
    drop(log);
    assert!(
        checkout
            .files_with(MARK)
            .iter()
            .any(|file| file.starts_with("log.db")),
        "rows that are only deleted leave their words in the file"
    );

    checkout.forget(&["--older-than", EVER]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    assert!(!written_in_part.exists());
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());
}

#[test]
fn calls_copied_from_a_sessions_subagents_go_with_the_session() {
    let checkout = Checkout::new();
    checkout.write_transcript(&checkout.root(), OWNERS, OTHERS_MARK);
    let subagents = checkout
        .projects()
        .join(lane::project_dir_name(&checkout.root()))
        .join(OWNERS)
        .join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let its_call = json!({
        "type": "assistant", "isSidechain": true, "timestamp": "2026-01-01T00:00:01Z",
        "message": {"content": [{
            "type": "tool_use", "id": "s1", "name": "Bash",
            "input": {"command": format!("echo {MARK}")}
        }]}
    });
    std::fs::write(subagents.join("agent-a1.jsonl"), format!("{its_call}\n")).unwrap();
    checkout.copy_calls(OWNERS);
    assert!(!checkout.files_with(MARK).is_empty());
    checkout.forget(&["--session", OWNERS]);
    assert_eq!(checkout.files_with(MARK), [""; 0]);
}

#[test]
fn calls_copied_from_a_thread_go_with_a_session_of_it() {
    let checkout = Checkout::new();
    let thread = "a-thread";
    checkout.log(|| {
        for (session, unit) in [(OWNERS, 7), (OTHER, 8)] {
            tracing::info!(name: "session.ended", unit, attempt = 1, session, thread, "session.ended");
        }
        tracing::debug!(
            name: "session.tool", unit = 7, attempt = 1, thread, tool = "Bash", input = MARK,
            "session.tool"
        );
        tracing::debug!(
            name: "owner_session.tool", holder = format!("{}{thread}", lane::T3_HOLDER_PREFIX),
            tool = "Bash", input = MARK,
            "owner_session.tool"
        );
        tracing::debug!(
            name: "session.tool", unit = 9, attempt = 1, tool = "Bash", input = OTHERS_MARK,
            "session.tool"
        );
    });
    let calls = &checkout.kept()["places"][0];
    assert_eq!(
        (&calls["sessions"], &calls["sessions_without_an_id"]),
        (&json!(2), &json!(1))
    );
    checkout.forget(&["--session", OWNERS]);
    assert_eq!(checkout.files_with(MARK), [""; 0]);
    checkout.forget(&["--all"]);
    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
}

#[test]
fn a_dry_run_removes_nothing_and_by_age_goes_only_what_has_nothing_recent() {
    let checkout = Checkout::with_everything_kept();
    let kept = checkout.kept();
    let would = checkout.forget(&["--all", "--dry-run"]);
    assert_eq!(would["sessions"], json!([OTHER, LANES, OWNERS]));
    assert_eq!(checkout.kept(), kept);
    assert!(!checkout.state().join(lane::FORGOTTEN_DIR).exists());

    let years_ago: Timestamp = "2020-01-01T00:00:00Z".parse().unwrap();
    Connection::open(wf::log_path(&checkout.state()))
        .unwrap()
        .execute(
            "UPDATE event SET at = ?1 WHERE json_extract(fields, '$.holder') = ?2 OR json_extract(fields, '$.session') = ?3",
            params![
                years_ago.as_microsecond(),
                format!("{}{OTHER}", lane::CLAUDE_HOLDER_PREFIX),
                OWNERS
            ],
        )
        .unwrap();
    let old = checkout.forget(&["--older-than", "1h", "--dry-run"]);
    assert_eq!(
        old["sessions"],
        json!([OTHER]),
        "calls of {OWNERS} were copied into the log just now"
    );

    let mut did = checkout.forget(&["--all"]);

    did["dry_run"] = json!(true);
    assert_eq!(did, would);
    for mark in [MARK, OTHERS_MARK] {
        assert_eq!(checkout.files_with(mark), [""; 0]);
    }
}

#[test]
fn what_is_kept_is_listed_by_place_goes_by_itself_nowhere_and_an_unknown_session_is_refused() {
    let checkout = Checkout::with_everything_kept();
    let kept = checkout.kept();
    let places: Vec<(&str, u64, bool)> = kept["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|place| {
            let holds_some = place["sessions"] != 0;
            assert_eq!(place["bytes"].as_u64().unwrap() > 0, holds_some, "{place}");
            assert_eq!(place["since"].is_string(), holds_some, "{place}");
            (
                place["place"].as_str().unwrap(),
                place["sessions"].as_u64().unwrap(),
                place["typed_by_a_person"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        places,
        [
            ("copied-calls", 3, true),
            ("logged-words", 0, true),
            ("refused-messages", 0, false),
            ("refused-calls", 1, false),
            ("session-output", 1, false),
            ("job-output", 0, false),
            ("lane-output", 0, true),
            ("prompts", 0, true),
            ("search-index", 2, true),
            ("session-facts", 2, false),
            ("follow-ups", 2, true),
            ("readings", 0, false),
            ("recaps", 2, true),
            ("words", 0, true),
            ("changed-files", 1, false)
        ]
    );
    assert_eq!(kept["forget_after_seconds"], Value::Null);
    let words = String::from_utf8(succeeds(checkout.wfactory(&["facts", "kept"])).stdout).unwrap();
    let projects = checkout.projects().display().to_string();
    for said in ["Nothing goes by itself", &projects] {
        assert!(words.contains(said), "no {said} in: {words}");
    }
    let scheduled = answers(checkout.wfactory(&["schedule", "list", "--json"]));
    assert!(!scheduled.to_string().contains("forget"), "{scheduled}");

    let refused = checkout.refuses_to_forget(&["--session", "nobody"]);
    assert!(refused.contains("facts list"), "{refused}");
    assert!(!checkout.state().join(lane::FORGOTTEN_DIR).exists());
}

const PROMPTED: &str = "You are reviewing this work";

fn is_of_the_store(file: &str) -> bool {
    file.starts_with(wf::DATABASE_FILE)
}

fn call(tool: &str, arguments: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}})
}

struct Lanes {
    github: GitHub,
}

impl Lanes {
    fn whose_sessions_hand_in(script: &str) -> Lanes {
        let github = GitHub::whose_stack_gate_never_runs(support::issue());
        github
            .world
            .workers_edit_by(&format!("echo hello >> greeting.txt\n{script}"));
        Lanes { github }
    }

    fn whose_session_calls(calls: &[Value], then: &str) -> Lanes {
        let mut asked = support::issue();
        asked["body"] = json!("The greeting is hard to change. Readers leave before it.");
        asked["labels"] = json!([{"name": "small"}]);
        let github = GitHub::whose_stack_gate_never_runs(asked);
        github.sessions_ask_their_server(calls, then);
        Lanes { github }
    }

    fn refuses_the_write(&self, nth: u32) {
        let fault = json!({"write": nth, "lands": false}).to_string();
        std::fs::write(self.github.world.at("pieces/fault"), fault).unwrap();
    }

    fn state(&self) -> PathBuf {
        self.github.world.at("state")
    }

    fn works_once(&self) {
        succeeds(self.github.runs(&["lane", "--name", "t", "--once"]));
    }

    fn reads(&self) {
        let lane = ["lane", "--name", "r", "--kind", "readings", "--until-empty"];
        succeeds(self.github.runs(&lane));
    }

    fn ended(&self, event: &str) -> Vec<String> {
        support::logged(&self.state(), event)
            .iter()
            .filter_map(|ended| ended["session"].as_str())
            .map(str::to_owned)
            .collect()
    }

    fn facts(&self, args: &[&str]) -> Command {
        let mut command = self.github.runs(&["facts"]);
        command
            .args(args)
            .env(lane::CONFIG_DIR_VAR, self.github.world.at("claude-config"));
        command
    }

    fn forgets(&self, session: &str) {
        succeeds(self.facts(&["forget", "--session", session]));
    }

    fn kept_in(&self, place: &str) -> Value {
        let kept = answers(self.facts(&["kept", "--json"]));
        let places = kept["places"].as_array().unwrap();
        let found = places.iter().find(|found| found["place"] == place);
        found.unwrap().clone()
    }

    fn files_with(&self, mark: &str) -> Vec<String> {
        files_with(&self.state(), mark)
            .into_iter()
            .filter(|file| !is_of_the_store(file))
            .collect()
    }

    fn pieces_filed(&self) -> usize {
        self.github.pieces("issues").as_array().unwrap().len()
    }

    fn logs_no_call_or_gather_with(&self, mark: &str) {
        let quoting = self.events_with(mark);
        for event in ["gather.failed", "gh.run"] {
            assert!(!quoting.contains(&String::from(event)), "{quoting:?}");
        }
    }

    fn start_of_the_prompt_with(&self, mark: &str) -> String {
        let prompts = files_under(&self.state().join(lane::PROMPTS_DIR));
        let prompt = prompts
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap())
            .find(|prompt| prompt.contains(mark))
            .unwrap();
        prompt.lines().next().unwrap().chars().take(60).collect()
    }

    fn events_with(&self, mark: &str) -> Vec<String> {
        let log = Connection::open(wf::log_path(&self.state())).unwrap();
        let mut named = log
            .prepare("SELECT DISTINCT name FROM event WHERE instr(fields, ?1) ORDER BY name")
            .unwrap();
        named
            .query_map([mark], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn what_sessions_were_asked_said_and_read_of_jobs_is_in_no_file_but_the_store_once_forgotten() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    let build = ["cargo", "build", "--workspace", "--all-targets"];
    world.installs("cargo", "exit 0");
    github.remembers_the_memory_of(&build);
    world.gate_first(&format!(
        "if [ \"$1\" = build ]; then echo {PRINTED}; exit 0; fi\necho {REPORTED}"
    ));
    world.gate_needs_lines(2);
    let answers_at = world.at("answers").display().to_string();
    let read_it = r#"job=$(grep -o 'job [0-9][0-9]*' "$answers" | head -n 1 | cut -d ' ' -f 2)
echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"job","arguments":{"id":'"$job"',"wait_seconds":60}}}' | "$wf" mcp >> "$answers""#;
    let start = call("start_job", &json!({"name": "build"}));
    github.sessions_ask_their_server(&[start], &format!("answers='{answers_at}'\n{read_it}"));
    let asks_and_reads = std::fs::read_to_string(world.at("edit")).unwrap();
    world.workers_edit_by(&format!(
        "if [ ! -f '{answers_at}' ]; then\n{asks_and_reads}fi\necho hello >> greeting.txt\nreport='made it say {OTHERS_MARK}'"
    ));
    world.next_review_finds(MARK);
    let lanes = Lanes { github };
    lanes.github.works_the_issue();
    lanes.github.another_change_lands();
    lanes.github.lands_what_is_finished();
    let answered = format!("{:?}", lanes.github.answers_of_their_server());
    assert!(answered.contains(PRINTED), "{answered}");
    let prompts = lanes.github.world.prompts();
    assert!(prompts[1].1.contains(REPORTED), "{prompts:#?}");
    let begins = lanes.start_of_the_prompt_with(MARK);
    assert_eq!(lanes.events_with(&begins), ["job.launched", "os.run"]);
    for mark in [MARK, PROMPTED, OTHERS_MARK] {
        assert!(
            lanes.events_with(mark).is_empty(),
            "the log has only the start of a long prompt and nothing of git's messages"
        );
    }
    for (mark, place) in [
        (MARK, lane::PROMPTS_DIR),
        (PROMPTED, lane::PROMPTS_DIR),
        (begins.as_str(), "log.db"),
        (REPORTED, lane::JOBS_DIR),
        (PRINTED, lane::JOBS_DIR),
    ] {
        let before = lanes.files_with(mark);
        assert!(
            before.iter().any(|file| file.starts_with(place)),
            "{before:?}"
        );
    }
    let launched = support::logged(&lanes.state(), "job.launched").len();

    lanes.forgets(&lanes.ended("review.ended")[0]);

    for mark in [MARK, PROMPTED, OTHERS_MARK, &begins] {
        assert_eq!(lanes.files_with(mark), [""; 0], "{mark}");
    }
    assert_eq!(lanes.kept_in("prompts")["bytes"], 0);

    lanes.forgets(&lanes.ended("session.ended")[0]);

    for mark in [REPORTED, PRINTED] {
        assert_eq!(lanes.files_with(mark), [""; 0], "{mark}");
    }
    for place in ["logged-words", "job-output"] {
        let kept = lanes.kept_in(place);
        assert_eq!(kept["sessions"], 0, "{kept}");
    }
    let left = support::logged(&lanes.state(), "job.launched");
    assert_eq!(left.len(), launched, "when each job ran stays");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn a_question_stays_while_its_unit_waits_and_leaves_with_answer_and_split_once_it_ended() {
    let asks = format!("outcome=needs\nreport='which greeting, {MARK}?'");
    let lanes = Lanes::whose_session_calls(&[], &asks);
    lanes.works_once();
    let asked = lanes.events_with(MARK);
    assert_eq!(
        asked,
        [
            "question.added",
            "run.ended",
            "transition",
            "wait.suspended"
        ]
    );
    let session = &lanes.ended("session.ended")[0];
    let refused = lanes
        .facts(&["forget", "--session", session])
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(lanes.events_with(MARK), asked);

    let answer = ["tracker", "answer", "1", "--note", OTHERS_MARK];
    succeeds(lanes.github.runs(&answer));
    lanes.refuses_the_write(1);
    let calls = [a_defect_of(PRINTED), a_split_into_pieces_of(REPORTED)];
    lanes.github.sessions_ask_their_server(&calls, "");
    lanes.works_once();
    let answers = lanes.github.answers_of_their_server();
    let refused = answers.iter().map(|answer| &answer["result"]["isError"]);
    assert_eq!(refused.collect::<Vec<_>>(), [true, false], "{answers:#?}");
    assert_eq!(lanes.pieces_filed(), 2);
    lanes.logs_no_call_or_gather_with(REPORTED);
    let told = lanes.ended("session.ended").pop().unwrap();
    let noted = lanes.events_with(OTHERS_MARK);
    for event in ["owner.acted", "question.resolved"] {
        assert!(noted.contains(&String::from(event)), "{noted:?}");
    }

    lanes.forgets(&told);

    for mark in [OTHERS_MARK, PRINTED, REPORTED] {
        assert_eq!(lanes.files_with(mark), [""; 0], "{mark}");
    }
    assert_eq!(lanes.events_with(MARK), [""; 0]);

    lanes.forgets(session);

    assert_eq!(lanes.files_with(MARK), [""; 0]);
}

fn a_defect_of(mark: &str) -> Value {
    call(
        "report_defect",
        &json!({
            "observed": {"command": format!("greet {mark}"), "output": format!("greet: no {mark}")},
            "reproduce": {"command": format!("greet {mark}")},
            "expected": format!("It greets {mark}.")
        }),
    )
}

fn a_split_into_pieces_of(mark: &str) -> Value {
    let piece = |key: &str, reason: &str| {
        json!({
            "key": key,
            "title": format!("Greet in {mark} {key}"),
            "reason": reason,
            "change": format!("Say {mark} first."),
            "doneWhen": [format!("The page says {mark}.")]
        })
    };
    let pieces = [
        piece("one", "The greeting is hard to change."),
        piece("two", "Readers leave before it."),
    ];
    call(
        "split",
        &json!({"issue": {"repo": "o/r", "number": 42}, "pieces": pieces}),
    )
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn a_split_leaves_with_its_session_also_when_github_refused_a_piece() {
    let lanes = Lanes::whose_session_calls(&[a_split_into_pieces_of(MARK)], "");
    lanes.refuses_the_write(2);
    lanes.works_once();
    assert_eq!(lanes.pieces_filed(), 1);
    assert_eq!(support::logged(&lanes.state(), "gather.failed").len(), 1);
    lanes.logs_no_call_or_gather_with(MARK);

    lanes.forgets(&lanes.ended("session.ended")[0]);

    assert_eq!(lanes.files_with(MARK), [""; 0]);
}

#[test]
fn what_a_unit_handed_in_leaves_with_a_session_known_only_by_its_thread_or_by_no_id() {
    let checkout = Checkout::new();
    let thread = "a-thread";
    let hands_in = |unit: i64, thread: Option<&str>, mark: &str| {
        let attempt = 1;
        tracing::info!(name: "session.ended", unit, attempt, thread, said = "cant", "session.ended");
        tracing::info!(name: "question.added", question = unit, title = format!("which {mark}?"), asked_by_unit = unit, "question.added");
        tracing::info!(name: "transition", machine = "unit", id = unit, to = "stuck", note = format!("can't: {mark}"), "transition");
        tracing::info!(name: "run.ended", unit, attempt, error = format!("can't: {mark}"), "run.ended");
        tracing::debug!(name: "git.run", args = "rev-parse HEAD", code = 0, "git.run");
    };
    checkout.log(|| {
        hands_in(7, Some(thread), MARK);
        hands_in(8, None, OTHERS_MARK);
        tracing::info!(name: "transition", machine = "unit", id = 9, to = "dropped", note = "no session ran", "transition");
    });
    let words = &checkout.kept()["places"][1];
    assert_eq!(
        (&words["sessions"], &words["sessions_without_an_id"]),
        (&json!(1), &json!(1))
    );

    checkout.forget(&["--session", thread]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());

    checkout.forget(&["--all"]);

    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
    let stays = support::logged(&checkout.state(), "transition");
    assert_eq!(stays[2]["note"], "no session ran");
}

#[test]
fn what_a_codex_thread_handed_in_goes_by_its_id_and_stays_while_its_unit_is_in_hand() {
    let checkout = Checkout::new();
    let [thread, another] = ["a-codex-thread", "another-codex-thread"];
    let holder = |thread: &str| format!("{}{thread}", lane::CODEX_HOLDER_PREFIX);
    let hands_in = |unit: i64, thread: &str, mark: &str| {
        tracing::info!(name: "session.ended", unit, attempt = 1, holder = holder(thread), said = "waits", "session.ended");
        tracing::info!(name: "transition", machine = "unit", id = unit, to = "waiting", note = format!("report: {mark}"), "transition");
    };
    checkout.log(|| {
        hands_in(LANES_UNIT + 1, thread, MARK);
        hands_in(LANES_UNIT, another, OTHERS_MARK);
    });
    checkout.claims_the_unit("lane-1");
    let words = &checkout.kept()["places"][1];
    assert_eq!(
        (&words["sessions"], &words["sessions_without_an_id"]),
        (&json!(2), &json!(0))
    );

    let refused = checkout.refuses_to_forget(&["--session", another]);
    assert!(refused.contains("holds unit 1"), "{refused}");
    checkout.forget(&["--session", thread]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());
}

#[test]
fn the_body_an_edit_replaced_is_never_in_the_log_and_the_rest_of_the_edit_leaves_it_once_forgotten()
{
    let checkout = Checkout::new();
    let edits = |args: &[&str]| {
        let edit = [&["tracker", "edit", "1"][..], args].concat();
        succeeds(checkout.wfactory(&edit));
    };
    edits(&["--title", MARK, "--body", OTHERS_MARK]);
    checkout.claims_the_unit("t");
    let mut store = store::Store::open(
        &checkout.state().join(wf::DATABASE_FILE),
        uuid::Uuid::now_v7(),
    )
    .unwrap();
    tracker::Tracker::new(&mut store)
        .escalate(UnitId(LANES_UNIT), 1, "no greeting fits", now())
        .unwrap();
    checkout.log(|| {
        tracing::info!(name: "session.ended", unit = LANES_UNIT, attempt = 1, session = LANES, "session.ended");
    });
    edits(&["--title", "Greet", "--body", "Say it.", "--note", REPORTED]);
    let edited = support::logged(&checkout.state(), "transition");
    assert!(
        edited.iter().any(|moved| moved["note"] == REPORTED),
        "{edited:?}"
    );
    let with_the_body = checkout.files_with(OTHERS_MARK);
    assert!(
        with_the_body.iter().all(|file| is_of_the_store(file)),
        "{with_the_body:?}"
    );

    checkout.forget(&["--session", LANES]);

    for mark in [MARK, OTHERS_MARK, REPORTED] {
        let files = checkout.files_with(mark);
        assert!(files.iter().any(|file| is_of_the_store(file)), "{files:?}");
        assert!(files.iter().all(|file| is_of_the_store(file)), "{files:?}");
    }
    let shown = answers(checkout.wfactory(&["tracker", "show", "1", "--json"]));
    assert!(shown.to_string().contains(OTHERS_MARK), "{shown}");
}

struct Refusals {
    checkout: Checkout,
    store: store::Store,
}

impl Refusals {
    fn of_an_old_question_of_the_lanes_session_and_one_of_nobody() -> Refusals {
        Refusals::of_old_questions_of_the_lanes_session_and(&Checkout::new, None)
    }

    fn of_old_questions_of_two_sessions() -> Refusals {
        let with_two_units = || {
            let checkout = Checkout::new();
            let unit = wf::add_unit(&checkout.state(), "Part", "", "issue").unwrap();
            assert_eq!(unit, OTHERS_UNIT);
            checkout.log(|| {
                tracing::info!(name: "session.ended", unit, attempt = 1, session = OTHER, "session.ended");
            });
            checkout
        };
        let asked_by = tracker::AskedBy {
            unit: UnitId(OTHERS_UNIT),
            attempt: 1,
        };
        Refusals::of_old_questions_of_the_lanes_session_and(&with_two_units, Some(asked_by))
    }

    fn of_old_questions_of_the_lanes_session_and(
        checkout: &dyn Fn() -> Checkout,
        asks_the_other: Option<tracker::AskedBy>,
    ) -> Refusals {
        let checkout = checkout();
        let long_ago = "2020-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
        let mut store = store::Store::open(
            &checkout.state().join(wf::DATABASE_FILE),
            uuid::Uuid::now_v7(),
        )
        .unwrap();
        let mut asks = |title: String, asked_by| {
            let question = tracker::NewQuestion {
                title: &title,
                asked_by,
                ..tracker::NewQuestion::default()
            };
            tracker::Tracker::new(&mut store)
                .add_question(&question, long_ago)
                .unwrap();
        };
        let by_the_unit = tracker::AskedBy {
            unit: UnitId(LANES_UNIT),
            attempt: 1,
        };
        asks(format!("which {MARK}?"), Some(by_the_unit));
        asks(format!("which {OTHERS_MARK}?"), asks_the_other);
        let told = long_ago + tracker::SETTLED_AFTER + SignedDuration::from_secs(1);
        let news = tracker::news(
            store.sql().unwrap(),
            tracker::Cursor::START,
            told,
            lane::USAGE_LIMIT_ENDED,
        )
        .unwrap();
        checkout.log(|| {
            tracing::info!(name: "session.ended", unit = LANES_UNIT, attempt = 1, session = LANES, "session.ended");
            tracker::Messages::new(&mut store)
                .record(&news.items, news.cursor, told)
                .unwrap();
        });
        Connection::open(wf::log_path(&checkout.state()))
            .unwrap()
            .execute("UPDATE event SET at = ?1", [long_ago.as_microsecond()])
            .unwrap();
        let mut refusals = Refusals { checkout, store };
        refusals.come_again(told + tracker::LONGEST_MESSAGE_PAUSE);
        refusals.come_again(now());
        refusals
    }

    fn are_held_together_and_come_again(&mut self) {
        let night = tracker::QuietHours::new("23:00-08:00".parse().unwrap());
        let mut messages = tracker::Messages::new(&mut self.store);
        messages.hold(&night, false, now()).unwrap();
        messages.gather_held(now()).unwrap();
        self.come_again(now());
    }

    fn come_again(&mut self, at: Timestamp) {
        let mut messages = tracker::Messages::new(&mut self.store);
        self.checkout.log(|| {
            while let Some(next) = messages.send_next("toy", tracker::Due::All, at).unwrap() {
                let tracker::Message { line, held, .. } = next.message;
                let repeats_it = Err(format!("no route for {line:?} {held:?}"));
                messages.answered(next.id, &repeats_it, at).unwrap();
            }
        });
    }

    fn in_the_store(&self, mark: &str) -> (i64, i64) {
        let query = "SELECT (SELECT count(*) FROM operator_message WHERE instr(last_why, ?1)),
                       (SELECT count(*) FROM transition WHERE instr(note, ?1))";
        Connection::open(self.checkout.state().join(wf::DATABASE_FILE))
            .unwrap()
            .query_row(query, [mark], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
    }

    fn are_in_the_log(&self, mark: &str) -> bool {
        let files = self.checkout.files_with(mark);
        files.iter().any(|file| !is_of_the_store(file))
    }

    fn places(&self) -> Vec<Value> {
        self.checkout.kept()["places"].as_array().unwrap()[1..=2].to_vec()
    }

    fn only_those_of_nobody_are_left(&self) {
        assert_eq!(self.in_the_store(MARK), (0, 0));
        assert!(!self.are_in_the_log(MARK));
        assert_eq!(self.in_the_store(OTHERS_MARK).0, 1);
        assert!(self.are_in_the_log(OTHERS_MARK));
        for place in self.places() {
            assert_eq!(place["bytes"], 0, "{place}");
        }
    }
}

#[test]
fn why_a_sender_refused_a_message_leaves_with_the_session_whose_question_it_repeats() {
    let refusals = Refusals::of_an_old_question_of_the_lanes_session_and_one_of_nobody();
    for mark in [MARK, OTHERS_MARK] {
        assert_eq!(refusals.in_the_store(mark), (1, 2), "{mark}");
        assert!(refusals.are_in_the_log(mark), "{mark}");
    }
    for place in refusals.places() {
        assert_eq!(place["sessions"], 1, "{place}");
        assert!(place["bytes"].as_u64().unwrap() > 0, "{place}");
    }

    refusals.checkout.forget(&["--session", LANES]);

    refusals.only_those_of_nobody_are_left();
    assert_eq!(refusals.in_the_store(OTHERS_MARK), (1, 2));
}

#[test]
fn why_a_sender_refused_what_was_held_together_leaves_with_a_session_whose_question_is_in_it() {
    let mut refusals = Refusals::of_an_old_question_of_the_lanes_session_and_one_of_nobody();
    refusals.are_held_together_and_come_again();
    for mark in [MARK, OTHERS_MARK] {
        assert_eq!(refusals.in_the_store(mark), (2, 3), "{mark}");
    }

    refusals.checkout.forget(&["--session", LANES]);

    assert_eq!(refusals.in_the_store(MARK), (0, 0));
    assert!(!refusals.are_in_the_log(MARK));
    assert_eq!(refusals.in_the_store(OTHERS_MARK), (1, 2));
}

#[test]
fn a_refusal_of_two_sessions_questions_is_counted_once_and_whole_for_whichever_is_forgotten() {
    let mut refusals = Refusals::of_old_questions_of_two_sessions();
    let would_go = |refusals: &Refusals, sessions: &[&str]| {
        let named = sessions.iter().flat_map(|session| ["--session", session]);
        let args: Vec<&str> = named.chain(["--dry-run"]).collect();
        let forgot = refusals.checkout.forget(&args);
        ["logged-words", "refused-messages"]
            .map(|place| from_place(&forgot, place)["bytes"].as_u64().unwrap())
    };
    let sizes = |refusals: &Refusals| {
        [&[LANES][..], &[OTHER], &[LANES, OTHER]].map(|sessions| would_go(refusals, sessions))
    };
    let apart = sizes(&refusals);
    refusals.are_held_together_and_come_again();
    let together = sizes(&refusals);

    for place in 0..2 {
        let [lanes, others, both] =
            [0, 1, 2].map(|asked| together[asked][place] - apart[asked][place]);
        assert!(lanes > 0, "{apart:?} {together:?}");
        assert_eq!([others, both], [lanes, lanes], "{apart:?} {together:?}");
    }
}

#[test]
fn a_message_refused_just_now_keeps_no_old_session_from_going_by_age() {
    let mut refusals = Refusals::of_an_old_question_of_the_lanes_session_and_one_of_nobody();

    let forgot = refusals.checkout.forget(&["--older-than", "30d"]);

    assert_eq!(forgot["sessions"], json!([LANES]));
    refusals.only_those_of_nobody_are_left();

    refusals.come_again(now() + tracker::LONGEST_MESSAGE_PAUSE);
    assert_eq!(refusals.in_the_store(MARK), (1, 1));
    refusals.checkout.forget(&["--older-than", "30d"]);

    refusals.only_those_of_nobody_are_left();
}

#[test]
fn what_a_lane_printed_goes_with_a_session_that_ran_meanwhile_once_the_lane_has_ended() {
    let checkout = Checkout::new();
    let output = |job: i64| {
        let path = jobs::output_in(&checkout.state().join(lane::JOBS_DIR), jobs::JobId(job));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("job.launched argv=[\"claude\", \"{MARK}\"]")).unwrap();
    };
    let launches = |job: i64| {
        output(job);
        tracing::info!(name: "job.launched", machine = "job", id = job, actor = lane::KEEPER_ACTOR, argv = "[\"wf\", \"lane\"]", "job.launched");
    };
    let ends = |job: i64| {
        tracing::info!(name: "job.ended", machine = "job", id = job, "job.ended");
    };
    checkout.log(|| {
        launches(80);
        ends(80);
        std::thread::sleep(std::time::Duration::from_millis(2));
        launches(81);
        launches(82);
        tracing::info!(name: "session.ended", unit = 7, attempt = 1, job = LANES_JOB, session = LANES, "session.ended");
        ends(81);
    });

    checkout.forget(&["--session", LANES]);

    assert_eq!(
        checkout.files_with(MARK),
        ["jobs/80.out", "jobs/82.out"],
        "no session ran beside lane 80, and lane 82 still writes its output"
    );

    checkout.log(|| ends(82));
    checkout.forget(&["--older-than", EVER]);

    assert_eq!(checkout.files_with(MARK), ["jobs/80.out"]);
}

fn from_place<'f>(forgot: &'f Value, place: &str) -> &'f Value {
    let places = forgot["from"].as_array().unwrap();
    places.iter().find(|from| from["place"] == place).unwrap()
}

#[test]
fn what_two_sessions_share_is_counted_once_and_whole_for_whichever_of_them_is_forgotten() {
    let checkout = Checkout::new();
    let others_unit = wf::add_unit(&checkout.state(), "Part", "", "issue").unwrap();
    let store = Connection::open(checkout.state().join(wf::DATABASE_FILE)).unwrap();
    for (unit, pull_request) in [(LANES_UNIT, 6), (others_unit, 7)] {
        store
            .execute(
                "INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at) VALUES (?1, 'o/r', ?2, ?3, ?2, 'u', 0)",
                params![unit, pull_request, format!("{pull_request}").repeat(40)],
            )
            .unwrap();
    }
    drop(store);
    let outputs = [(80, "lane-output"), (91, "job-output")].map(|(job, place)| {
        let path = jobs::output_in(&checkout.state().join(lane::JOBS_DIR), jobs::JobId(job));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{place} {MARK}")).unwrap();
        let bytes = std::fs::metadata(&path).unwrap().len();
        (path, place, bytes)
    });
    let argv = format!("[\"{MARK}\"]");
    let shared = outputs
        .each_ref()
        .map(|(_, place, bytes)| (*place, *bytes))
        .into_iter()
        .chain([("logged-words", argv.len() as u64)])
        .collect::<Vec<_>>();
    checkout.log(|| {
        tracing::info!(name: "job.launched", machine = "job", id = 80, actor = lane::KEEPER_ACTOR, "job.launched");
        for (unit, job, session) in [(LANES_UNIT, LANES_JOB, LANES), (others_unit, LANES_JOB + 1, OTHER)] {
            tracing::info!(name: "session.ended", unit, attempt = 1, job, session, "session.ended");
        }
        tracing::info!(name: "job.ended", machine = "job", id = 80, "job.ended");
        let gate = tracing::info_span!("stack_lander.gate", pull_requests = ?[6, 7]);
        gate.in_scope(|| {
            let tag = format!("{}run1:head:0", lane::STACK_GATE_TAG);
            tracing::info!(name: "job.launched", machine = "job", id = 91, tag, actor = "owner", argv, "job.launched");
        });
        tracing::info!(name: "job.ended", machine = "job", id = 91, "job.ended");
    });
    let reports = |forgot: &Value, sessions: u64| {
        for (place, bytes) in &shared {
            let from = from_place(forgot, place);
            assert_eq!(
                (&from["sessions"], &from["bytes"]),
                (&json!(sessions), &json!(bytes)),
                "{from}"
            );
        }
    };
    for session in [LANES, OTHER] {
        reports(&checkout.forget(&["--session", session, "--dry-run"]), 1);
    }
    let both = ["--session", LANES, "--session", OTHER, "--dry-run"];
    reports(&checkout.forget(&both), 2);

    checkout.claims_the_unit("a-lane");
    let refused = checkout.refuses_to_forget(&["--session", LANES]);
    assert!(refused.contains("holds unit 1"), "{refused}");
    reports(&checkout.forget(&["--session", OTHER]), 1);

    let removed = support::logged(&checkout.state(), "sessions.removed_from");
    for (path, ..) in &outputs {
        assert!(!path.exists(), "{}", path.display());
    }
    for (place, bytes) in &shared {
        let logged: Vec<&Value> = removed
            .iter()
            .filter(|from| from["place"] == *place)
            .map(|from| &from["bytes"])
            .collect();
        assert_eq!(logged, [&json!(bytes)], "{place}");
    }
}

#[test]
fn what_a_session_said_of_a_merge_conflict_leaves_the_log_and_its_jobs_output() {
    let checkout = Checkout::new();
    let settles = |job: i64, session: &str, mark: &str| {
        let tag = format!("{}head-{job}:1", lane::CONFLICT_TAG);
        tracing::info!(name: "job.launched", machine = "job", id = job, tag, argv = "[\"settle-conflict\"]", "job.launched");
        tracing::info!(name: "conflict.session_ended", session, "conflict.session_ended");
        let why = format!("settle-conflict: exit 3\nCANNOT: {mark}");
        tracing::info!(name: "conflict.moved", machine = "conflict", pull_request = job, event = "not_settled", why, "conflict.moved");
        tracing::info!(name: "conflict.reused", pull_request = job, left = "greeting.txt", compiled = false, why, "conflict.reused");
        let output = jobs::output_in(&checkout.state().join(lane::JOBS_DIR), jobs::JobId(job));
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(output, format!("CANNOT: {mark}")).unwrap();
    };
    checkout.log(|| {
        settles(71, LANES, MARK);
        settles(72, OTHER, OTHERS_MARK);
    });

    checkout.forget(&["--session", LANES]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    let left = checkout.files_with(OTHERS_MARK);
    assert!(left.contains(&String::from("jobs/72.out")), "{left:?}");
    assert!(
        left.iter().any(|file| file.starts_with("log.db")),
        "{left:?}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn a_forgotten_reading_leaves_its_folder_and_the_readings_say_so() {
    let lanes = Lanes::whose_sessions_hand_in("");
    let world = &lanes.github.world;
    let says = |words: &str| json!({"verdict": "agrees", "words": words});
    let reading = json!({
        "outcome": format!("The page greets in {MARK}."),
        "scope": {"in": ["the greeting"], "out": []},
        "decisions": [{"question": "Which greeting?", "whose": "owner"}],
        "proof": ["The page greets."]
    });
    let grade = json!({
        "outcome": says(&format!("in {MARK}")),
        "scope.in": says("the greeting"),
        "scope.out": says(""),
        "decisions": says("Which greeting?"),
        "proof": says("page greets")
    });
    for (name, answer) in [("reading", reading), ("grade", grade)] {
        std::fs::write(world.at(name), answer.to_string()).unwrap();
    }
    world.workers_edit_by(&format!(
        "if [ -f .wf-gathered/reading.json ]; then report=$(cat '{}'); else report=$(cat '{}'); fi",
        world.at("grade").display(),
        world.at("reading").display()
    ));
    succeeds(lanes.github.runs(&["reading", "42", "--readers", "2"]));
    lanes.reads();
    succeeds(lanes.github.runs(&["reading", "grade", "1"]));
    lanes.reads();
    let kept = |name: &str| lanes.state().join("readings/unit-1").join(name);
    let of = |reader: u32| {
        let read = std::fs::read(kept(&format!("reader-{reader}.json"))).unwrap();
        let read: Value = serde_json::from_slice(&read).unwrap();
        read["session"].as_str().unwrap().to_owned()
    };
    let (first, second) = (of(1), of(2));
    let of_its_grade: Value =
        serde_json::from_slice(&std::fs::read(kept("grade-1.json")).unwrap()).unwrap();
    assert_eq!(files_with(&lanes.state().join("readings"), MARK).len(), 4);
    for name in ["reader-1", "grade-1"] {
        let whole = std::fs::read(kept(&format!("{name}.json"))).unwrap();
        let cut_off = &whole[..whole.len() - 3];
        std::fs::write(kept(&format!("{name}.partial")), cut_off).unwrap();
    }

    lanes.forgets(&first);

    assert_eq!(
        files_with(&lanes.state().join("readings"), MARK),
        ["unit-1/grade-2.json", "unit-1/reader-2.json"]
    );
    assert_eq!(files_with(&lanes.state().join("readings"), &first), [""; 0]);
    let shows = |args: &[&str]| {
        let shown = succeeds(lanes.github.runs(args));
        String::from_utf8(shown.stdout).unwrap()
    };
    let shown = shows(&["reading", "show", "1"]);
    for said in ["1 graded, 1 invalid", "1 forgotten on request"] {
        assert!(shown.contains(said), "no {said} in: {shown}");
    }

    lanes.forgets(&second);

    assert_eq!(lanes.files_with(MARK), [""; 0]);
    let grader = of_its_grade["session"].as_str().unwrap();
    assert!(lanes.ended("session.ended").contains(&grader.to_owned()));
}

#[test]
fn words_an_earlier_build_logged_are_cut_and_the_rest_of_each_row_stays() {
    let checkout = Checkout::new();
    let (unit, attempt) = (LANES_UNIT, 1);
    let replays_otherwise = lane::Stop::FromAnotherBuild {
        seq: 3,
        began_by: String::from("an earlier wf build"),
        build: os::Build::of(b"later"),
        journal: format!("session with prompt = \"{MARK}\""),
        program: String::from("session with prompt = \"Greet\""),
    };
    checkout.log(|| {
        let run = tracing::info_span!("run", unit, attempt);
        let _run = run.enter();
        let step = tracing::info_span!("step", unit, attempt, seq = 3, kind = "session");
        step.in_scope(|| {
            tracing::info!(name: "worker.selected", unit, attempt, job = LANES_JOB, session = LANES, uncommitted_files = format!("[{MARK:?}]"), "worker.selected");
            tracing::debug!(name: "os.run", command = format!("systemd-run --user -- claude -- {MARK}"), code = 0, "os.run");
            tracing::info!(name: "job.refused", argv = format!("[\"claude\", \"{MARK}\"]"), why = "no room", "job.refused");
        });
        tracing::debug!(name: "git.run", args = format!("commit -q -m unit 1: Greet\n\n{MARK}"), code = 0, "git.run");
        tracing::debug!(name: "gh.run", args = format!("pr edit 6 --body {MARK}"), code = 0, "gh.run");
        tracing::debug!(name: "gh.run", args = format!("api -X POST repos/o/r/issues -f title={MARK} -f body=(9 bytes)"), code = 0, "gh.run");
        tracing::warn!(name: "gather.failed", unit, attempt, gathered = "pieces", why = format!("gh api -f body={MARK} failed"), "gather.failed");
        tracing::warn!(name: "observe.failed", unit, attempt, observed = "split", why = format!("no valid split: {MARK}"), "observe.failed");
        tracing::warn!(name: "mcp.message_not_given", unit, attempt, effect = 3, why = format!("message 1 to a session: its record holds {MARK}"), "mcp.message_not_given");
        tracing::info_span!("tool", unit, attempt, effect = 3, tool = "run_check").in_scope(|| {
            tracing::warn!(name: "mcp.failure_not_explained", why = format!("no guide for a check that said {MARK}"), "mcp.failure_not_explained");
            tracing::info!(name: "work.not_started", branch = "wf/greet", why = format!("git commit-tree -m Take title:{MARK} failed"), "work.not_started");
        });
        tracing::warn!(name: "pull_request.repair_asked_again", unit, attempt, tries = 1, why = format!("submitted waits naming no job: {MARK}"), "pull_request.repair_asked_again");
        tracing::info!(name: "plans.made", unit, attempt, plans = 2, died = format!("planner 2: {MARK}"), "plans.made");
        tracing::info!(name: "handover.failed_tests_have_no_target", why = format!("no test target of this workspace is tests/{MARK}.rs"), "handover.failed_tests_have_no_target");
        tracing::debug!(name: "git.run", args = "rev-parse HEAD", code = 0, "git.run");
        tracing::debug!(name: "os.run", command = "systemctl --user stop wf-70", code = 0, "os.run");
        tracing::info!(name: "transition", machine = "unit", id = unit, to = "blocked", note = format!("can't: {MARK}"), "transition");
    });
    checkout.log(|| {
        tracing::info!(name: "job.launched", machine = "job", id = LANES_JOB, argv = format!("[\"claude\", \"{MARK}\"]"), dir = "/work", "job.launched");
        tracing::info!(name: "unit.attempt_not_counted", unit, attempt, why = %replays_otherwise, "unit.attempt_not_counted");
        tracing::info!(name: "job.launched", machine = "job", id = 71, argv = "[\"make\"]", "job.launched");
        tracing::info!(name: "question.added", question = 5, title = format!("which {MARK}?"), asked_by_unit = unit, asked_by_attempt = attempt, "question.added");
        tracing::debug!(name: "owner.acted", action = "answer", question = 5, title = format!("which {MARK}?"), reason = format!("say {MARK}"), "owner.acted");
    });

    checkout.forget(&["--session", LANES]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    let of = |name: &str| support::logged(&checkout.state(), name);
    let launched = of("job.launched");
    assert_eq!(
        launched[0],
        json!({"machine": "job", "id": LANES_JOB, "dir": "/work"})
    );
    assert_eq!(launched[1]["argv"], r#"["make"]"#);
    assert_eq!(of("git.run")[1]["args"], "rev-parse HEAD");
    assert_eq!(of("os.run")[1]["command"], "systemctl --user stop wf-70");
    assert_eq!(of("transition")[0]["to"], "blocked");
    assert_eq!(
        of("unit.attempt_not_counted"),
        [json!({"unit": unit, "attempt": attempt})]
    );
    assert_eq!(
        of("plans.made"),
        [json!({"unit": unit, "attempt": attempt, "plans": 2})]
    );
    assert_eq!(
        of("mcp.message_not_given"),
        [json!({"unit": unit, "attempt": attempt, "effect": 3})]
    );
    assert_eq!(of("mcp.failure_not_explained"), [json!({})]);
    assert_eq!(of("work.not_started"), [json!({"branch": "wf/greet"})]);
    assert_eq!(
        of("pull_request.repair_asked_again"),
        [json!({"unit": unit, "attempt": attempt, "tries": 1})]
    );
}

#[test]
fn a_job_a_session_started_leaves_its_command_and_output_once_it_has_ended() {
    let checkout = Checkout::new();
    let runs = |session: Option<&str>, args: &[&str]| {
        let mut command = checkout.wfactory(&["--json", "job"]);
        command.args(args);
        if let Some(session) = session {
            command.env(lane::CLAUDE_SESSION_VAR, session);
        }
        command
    };
    let starts = |session: Option<&str>, mark: &str| {
        let says = format!("echo {mark}");
        let start = ["start", "--", "sh", "-c", &says];
        answers(runs(session, &start))["id"].to_string()
    };
    let kept_with = |mark: &str| {
        let mut files = checkout.files_with(mark);
        files.retain(|file| !is_of_the_store(file));
        files
    };
    let of_a_session = starts(Some(OWNERS), MARK);
    let too_large = ["start", "--memory-needed", "1000000G", "--", "echo", MARK];
    let refused = runs(Some(OWNERS), &too_large).output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    for (session, mark) in [(Some(OWNERS), MARK), (None, OTHERS_MARK)] {
        let names_no_program = format!("greet {mark}");
        runs(session, &["start", "--", &names_no_program])
            .output()
            .unwrap();
        let moved = support::logged(&checkout.state(), "transition");
        let detail = moved.last().unwrap()["detail"].as_str().unwrap();
        for said in [mark, jobs::PROGRAM_MISSING] {
            assert!(detail.contains(said), "no {said} in {detail}");
        }
    }
    let of_a_shell = starts(None, OTHERS_MARK);

    let not_yet = checkout.refuses_to_forget(&["--session", OWNERS]);
    let look_again = format!("job observe {of_a_session}");
    assert!(not_yet.contains(&look_again), "{not_yet}");
    for job in [&of_a_session, &of_a_shell] {
        succeeds(runs(None, &["wait", job, "--timeout", "1m"]));
    }
    for (mark, job) in [(MARK, &of_a_session), (OTHERS_MARK, &of_a_shell)] {
        let output = format!("jobs/{job}.out");
        let files = kept_with(mark);
        assert!(files.contains(&output), "no {output} in {files:?}");
    }
    assert_eq!(support::logged(&checkout.state(), "job.refused").len(), 1);

    checkout.forget(&["--session", OWNERS]);

    assert_eq!(kept_with(MARK), [""; 0]);
    assert_eq!(kept_with(OTHERS_MARK).len(), 2, "its log and its output");

    checkout.forget(&["--all"]);

    assert_eq!(kept_with(OTHERS_MARK), [""; 0]);
}

const TARGET_PACKAGE: &str = "small";

fn a_target_marked(mark: &str) -> String {
    format!("-p {TARGET_PACKAGE} --test {mark}")
}

fn a_world_with_tests_marked(marks: &[&str]) -> GitHub {
    let github = GitHub::whose_stack_gate_never_runs(support::issue());
    let world = &github.world;
    let target = |mark: &&str| {
        json!({
            "kind": ["test"], "name": mark, "test": true,
            "src_path": world.repo().join(format!("tests/{mark}.rs"))
        })
    };
    let targets: Vec<Value> = marks.iter().map(target).collect();
    let metadata = json!({
        "workspace_root": world.repo(),
        "packages": [{"name": TARGET_PACKAGE, "targets": targets}]
    });
    std::fs::write(world.at("metadata"), metadata.to_string()).unwrap();
    let metadata = world.at("metadata").display().to_string();
    world.gate_first(&format!(
        "case \"$1\" in metadata) cat '{metadata}'; exit 0;; test) exit 0;; esac"
    ));
    for mark in marks {
        let target = a_target_marked(mark);
        let test: Vec<&str> = ["cargo", "test"]
            .into_iter()
            .chain(target.split(' '))
            .collect();
        github.remembers_the_memory_of(&test);
    }
    succeeds(github.runs(&["facts", "forget", "--all"]));
    github
}

fn starts_the_test_marked(mark: &str) -> Value {
    call(
        "start_job",
        &json!({"name": "test", "target": a_target_marked(mark)}),
    )
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn targets_sessions_gave_jobs_a_filed_defect_and_a_report_handed_back_leave_with_them() {
    let lanes = Lanes {
        github: a_world_with_tests_marked(&[MARK, OTHERS_MARK]),
    };
    for mark in [MARK, OTHERS_MARK] {
        assert_eq!(lanes.files_with(mark), [""; 0]);
    }
    let mut server = lanes.github.runs(&["mcp"]);
    server.env(lane::CLAUDE_SESSION_VAR, OWNERS);
    let told = support::told(server, &starts_the_test_marked(OTHERS_MARK));
    let answered = String::from_utf8(told.stdout).unwrap();
    assert!(answered.contains("started the job test"), "{answered}");
    let started = &support::logged(&lanes.state(), "job.started_by_owner_session")[0];
    let job = started["job"].to_string();
    succeeds(lanes.github.runs(&["job", "observe", &job]));
    assert_eq!(lanes.events_with(OTHERS_MARK), ["job.launched", "os.run"]);

    lanes.forgets(OWNERS);

    assert_eq!(lanes.files_with(OTHERS_MARK), [""; 0]);

    lanes.github.sessions_ask_their_server(
        &[a_defect_of(PRINTED), starts_the_test_marked(MARK)],
        &format!("outcome=hands-back\nreport='no greeting fits {REPORTED}'"),
    );
    lanes.works_once();
    let answers = lanes.github.answers_of_their_server();
    assert_eq!(answers[0]["result"]["isError"], false, "{answers:#?}");
    let started = answers[1].to_string();
    assert!(started.contains("started the job test"), "{started}");
    assert_eq!(lanes.events_with(MARK), ["job.launched", "os.run"]);
    assert_eq!(lanes.events_with(REPORTED), ["transition"]);

    lanes.forgets(&lanes.ended("session.ended")[0]);

    for mark in [MARK, PRINTED, REPORTED] {
        assert_eq!(lanes.files_with(mark), [""; 0], "{mark}");
    }
}

#[test]
fn what_an_earlier_build_logged_of_jobs_and_their_targets_is_cut_from_events_and_spans() {
    let checkout = Checkout::new();
    let failed = |job: i64, tag: Option<&str>, mark: &str| {
        let detail =
            json!({"ended": "lost", "why": format!("no {mark}"), jobs::PROGRAM_MISSING: mark});
        tracing::info!(name: "job.launched", machine = "job", id = job, name = format!("wf-1-{job}"), tag, actor = "owner", "job.launched");
        tracing::info!(name: "transition", machine = "job", id = job, to = "lost", note = format!("no {mark}"), detail = detail.to_string(), "transition");
        tracing::info!(name: "job.ended", machine = "job", id = job, "job.ended");
    };
    let named = |mark: &str| format!("test {}", a_target_marked(mark));
    let (unit, attempt) = (LANES_UNIT, 1);
    checkout.log(|| {
        let holder = format!("{}{OWNERS}", lane::CLAUDE_HOLDER_PREFIX);
        tracing::info!(name: "mcp.owner_session_started", owner_session = "0193abc", holder, "mcp.owner_session_started");
        let start = tracing::info_span!("start_job", owner_session = "0193abc", job_name = named(MARK));
        start.in_scope(|| {
            failed(90, Some("o0193abc.j2.r1.l60000"), MARK);
            tracing::info!(name: "job.started_by_owner_session", owner_session = "0193abc", run = named(MARK), job = 90, "job.started_by_owner_session");
        });
        failed(91, None, OTHERS_MARK);
        let shell = tracing::info_span!("cmd", session = OWNERS);
        shell.in_scope(|| {
            let planned = json!({"at": "2026-01-01T00:00:00Z", "words": ["job", "start", "--", MARK]});
            tracing::info!(name: "transition", machine = "planned_command", id = 1, to = "planned", note = "", detail = planned.to_string(), "transition");
            tracing::debug!(name: "owner.acted", action = "plan-command", planned_command = 1, command = format!("job start -- {MARK}"), "owner.acted");
        });
        for (wait, mark) in [("wait-1", MARK), ("wait-2", OTHERS_MARK)] {
            let held = tracing::info_span!("cmd", session = (mark == MARK).then_some(OWNERS));
            held.in_scope(|| {
                tracing::info!(name: "job.memory_hold", machine = "memory_hold", wait, argv = format!("[{mark:?}]"), "job.memory_hold");
            });
        }

        tracing::info!(name: "session.ended", unit, attempt, job = LANES_JOB, session = LANES, "session.ended");
        let start = tracing::info_span!("start_job", unit, attempt, job_name = named(LANES));
        start.in_scope(|| {
            tracing::info!(name: "job.started_by_session", unit, attempt, run = named(LANES), job = 92, "job.started_by_session");
        });
        tracing::info!(name: "handover.chosen", unit, attempt, targets = named(MARK), why = MARK, "handover.chosen");
        tracing::info!(name: "review.ended", unit, attempt, session = LANES, why_no_answer = MARK, "review.ended");
        let said = json!({"pr": "closed", "comment": MARK}).to_string();
        tracing::info!(name: "probe.met", probe = lane::PR_PROBE, arg = lane::pr_arg(6, "abc", UnitId(unit), 1), detail = said, "probe.met");
        tracing::info!(name: "transition", machine = "unit", id = unit, to = "done", note = MARK, detail = r#"{"attempt":1}"#, "transition");
    });

    checkout.forget(&["--session", OWNERS]);

    let left = checkout.kept()["places"][1]["sessions"].clone();
    assert_eq!(left, 1, "only the lane's session still has words");
    let log = |query: &str| {
        let log = Connection::open(wf::log_path(&checkout.state())).unwrap();
        log.query_row(query, [MARK], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let in_spans = "SELECT count(*) FROM span WHERE instr(fields, ?1)";
    assert_eq!(log(in_spans), 0);

    checkout.forget(&["--session", LANES]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    let moved = support::logged(&checkout.state(), "transition");
    let of_the_unit = moved.iter().find(|moved| moved["machine"] == "unit");
    assert_eq!(of_the_unit.unwrap()["detail"], r#"{"attempt":1}"#);
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());
    let targets_of_the_lane = "SELECT count(*) FROM (SELECT fields FROM event UNION ALL SELECT fields FROM span) WHERE instr(fields, 'test -p') AND ?1 != ''";
    assert_eq!(log(targets_of_the_lane), 0);

    checkout.forget(&["--all"]);

    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
}

#[test]
fn what_jobs_of_a_persons_session_and_gates_of_a_stack_printed_goes_with_whose_they_were() {
    let checkout = Checkout::new();
    let store = Connection::open(checkout.state().join(wf::DATABASE_FILE)).unwrap();
    store
        .execute(
            "INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at) VALUES (?1, 'o/r', 42, ?2, 6, 'u', 0)",
            params![LANES_UNIT, "a".repeat(40)],
        )
        .unwrap();
    drop(store);
    let runs = |job: i64, tag: &str, mark: &str| {
        let output = jobs::output_in(&checkout.state().join(lane::JOBS_DIR), jobs::JobId(job));
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(output, mark).unwrap();
        tracing::info!(name: "job.launched", machine = "job", id = job, name = format!("wf-1-{job}"), tag, actor = "owner", argv = format!("[\"{mark}\"]"), "job.launched");
        tracing::debug!(name: "os.run", command = format!("systemd-run --user --unit wf-1-{job} --quiet -- {mark}"), code = 0, "os.run");
        tracing::info!(name: "job.ended", machine = "job", id = job, "job.ended");
    };
    checkout.log(|| {
        let holder = format!("{}{OWNERS}", lane::CLAUDE_HOLDER_PREFIX);
        tracing::info!(name: "mcp.owner_session_started", owner_session = "0193abc", holder, "mcp.owner_session_started");
        runs(90, "o0193abc.j2.r1.l60000", MARK);
        tracing::info!(name: "session.ended", unit = LANES_UNIT, attempt = 1, job = LANES_JOB, session = LANES, "session.ended");
        let gate = tracing::info_span!("stack_lander.gate", pull_requests = ?[6, 7]);
        gate.in_scope(|| runs(91, &format!("{}run1:head:0", lane::STACK_GATE_TAG), OTHERS_MARK));
        runs(92, "run1.m1.n1", "a-lane-of-up");
    });

    checkout.forget(&["--session", OWNERS]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    let left = checkout.files_with(OTHERS_MARK);
    assert!(left.contains(&String::from("jobs/91.out")), "{left:?}");

    checkout.forget(&["--session", LANES]);

    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
    checkout.forget(&["--all"]);
    assert!(!checkout.files_with("a-lane-of-up").is_empty());
}

#[test]
fn a_subagent_whose_file_is_gone_is_told_as_its_recap_saw_it_end_until_it_is_sent_on() {
    let checkout = Checkout::new();
    let folder = checkout
        .projects()
        .join(lane::project_dir_name(&checkout.root()));
    let line = |at: usize, kind: &str, message: Value| {
        json!({
            "type": kind, "uuid": format!("u{at}"), "sessionId": OWNERS, "entrypoint": "cli",
            "timestamp": format!("2026-01-01T00:01:{at:02}Z"), "message": message,
        })
        .to_string()
    };
    let calls = |at: usize, tool: &str, input: Value, answer: &str| {
        let id = format!("call-{at}");
        let call = json!({
            "id": id, "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}],
        });
        let result = json!({"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": false, "content": answer},
        ]});
        let lines = [line(at, "assistant", call), line(at + 1, "user", result)];
        lines.join("\n") + "\n"
    };
    let launched = calls(
        1,
        "Agent",
        json!({"description": "Look", "prompt": "p"}),
        "Async agent launched successfully.\nagentId: a0 (internal)",
    );
    let transcript = folder.join(format!("{OWNERS}.jsonl"));
    let subagents = folder.join(OWNERS).join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    std::fs::write(&transcript, &launched).unwrap();
    let about = json!({"description": "Look", "toolUseId": "call-1", "spawnDepth": 1});
    std::fs::write(subagents.join("agent-a0.meta.json"), about.to_string()).unwrap();
    let answer = json!({
        "id": "r", "stop_reason": "end_turn", "content": [{"type": "text", "text": "Two bugs."}],
    });
    let its_own = line(9, "assistant", answer);
    std::fs::write(subagents.join("agent-a0.jsonl"), its_own).unwrap();
    checkout.writes_a_recap(OWNERS);
    std::fs::remove_dir_all(&subagents).unwrap();
    let printed = || {
        let mut show = checkout.wfactory(&["sessions", "show", OWNERS, "--subagent", "1"]);
        String::from_utf8(show.output().unwrap().stdout).unwrap()
    };

    let gone = printed();

    assert!(
        gone.contains("It finished after 8s, changed no file."),
        "{gone}"
    );
    assert!(gone.contains("Its report is no longer kept."), "{gone}");

    let resumed = r#"{"success":true,"message":"Resuming agent a0","resumedAgentId":"a0"}"#;
    let sent_on = calls(20, "SendMessage", json!({"to": "a0"}), resumed);
    std::fs::write(&transcript, launched + &sent_on).unwrap();
    let runs = printed();
    assert!(
        runs.contains("It was still running when last seen"),
        "{runs}"
    );
}

#[test]
fn the_recap_of_a_forgotten_session_is_gone_and_is_not_made_again() {
    let checkout = Checkout::with_everything_kept();
    let shown = |session: &str| {
        let mut show = checkout.wfactory(&["sessions", "show", session]);
        let output = show.output().unwrap();
        (output.status.success(), format!("{output:?}"))
    };
    assert!(shown(OWNERS).0);
    let subagents = checkout
        .projects()
        .join(lane::project_dir_name(&checkout.root()))
        .join(OWNERS)
        .join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    std::fs::write(
        subagents.join("agent-a0.meta.json"),
        json!({"description": "Look", "spawnDepth": 1}).to_string(),
    )
    .unwrap();
    let report = "Two bugs.\nThe second is in the greeting.";
    let answers = json!({
        "type": "assistant", "uuid": "u", "sessionId": OWNERS, "isSidechain": true,
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {"id": "r", "stop_reason": "end_turn", "content": [{"type": "text", "text": report}]},
    });
    std::fs::write(subagents.join("agent-a0.jsonl"), answers.to_string()).unwrap();
    let whole_report = || {
        let mut show = checkout.wfactory(&["sessions", "show", OWNERS, "--subagent", "1"]);
        show.output().unwrap()
    };
    let printed = whole_report();
    let printed = String::from_utf8(printed.stdout).unwrap();
    assert!(
        printed.contains(&format!("nothing checked:\n\n{report}")),
        "{printed}"
    );
    checkout.writes_a_recap(OWNERS);
    std::fs::remove_dir_all(&subagents).unwrap();
    let printed = String::from_utf8(whole_report().stdout).unwrap();
    assert!(
        printed.contains("Its report is no longer kept."),
        "{printed}"
    );
    let told = checkout
        .state()
        .join("recaps")
        .join(format!("claude-code.{OWNERS}.told"));
    checkout.write_transcript(&checkout.root(), NAMED, OTHERS_MARK);
    let asked = json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": OWNERS,
        "cwd": checkout.root(),
        "prompt": format!("Go on from {NAMED}"),
    });
    let hook = checkout.wfactory(&["hook", "claude-code"]);
    let answer = String::from_utf8(support::told(hook, &asked).stdout).unwrap();
    assert!(answer.contains(NAMED), "{answer}");
    assert!(told.exists());
    checkout.forget(&["--session", OWNERS]);
    assert!(!told.exists());
    checkout.writes_a_recap(OWNERS);

    let (found, said) = shown(OWNERS);
    assert!(!found && said.contains("forgotten on request"), "{said}");
    assert!(!whole_report().status.success());
    let recaps = checkout.state().join("recaps");
    let kept: Vec<String> = std::fs::read_dir(recaps)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept, [format!("claude-code.{OTHER}.json")]);
}

#[test]
fn a_question_no_guide_answered_leaves_with_the_session_that_asked_it() {
    let checkout = Checkout::new();
    let asks = |mark: &str| {
        tracing::info!(name: "guide.not_found", question = format!("how to {mark}?"), "guide.not_found");
    };
    checkout.log(|| {
        let holder = format!("{}{OWNERS}", lane::CLAUDE_HOLDER_PREFIX);
        tracing::info!(name: "mcp.owner_session_started", owner_session = "0193abc", holder, "mcp.owner_session_started");
        tracing::info_span!("tool", owner_session = "0193abc", tool = "ask_guides")
            .in_scope(|| asks(MARK));
        let (unit, attempt) = (LANES_UNIT, 1);
        tracing::info!(name: "session.ended", unit, attempt, job = LANES_JOB, session = LANES, "session.ended");
        tracing::info_span!("tool", unit, attempt, tool = "ask_guides")
            .in_scope(|| asks(OTHERS_MARK));
    });

    checkout.forget(&["--session", OWNERS]);

    assert_eq!(checkout.files_with(MARK), [""; 0]);
    assert!(!checkout.files_with(OTHERS_MARK).is_empty());

    checkout.forget(&["--session", LANES]);

    assert_eq!(checkout.files_with(OTHERS_MARK), [""; 0]);
}
