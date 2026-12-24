#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::{Connection, params};
use support::github::GitHub;
use support::{answers, git, succeeds, wfactory};
use tracing_subscriber::layer::SubscriberExt;
use wf::{SignedDuration, Timestamp, UnitId, Value, json};

const OWNERS: &str = "of-the-owner";
const LANES: &str = "of-a-lane";
const OTHER: &str = "another-of-the-owner";
const MARK: &str = "xylophone-marmalade";
const OTHERS_MARK: &str = "bassoon-chutney";
const EVER: &str = "36500d";
const LANES_JOB: i64 = 70;
const LANES_UNIT: i64 = 1;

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
        checkout.run_the_lanes_session();
        checkout.collect();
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
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), write);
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
        let mut hook = wfactory(self.dir.path());
        hook.args(["hook", "claude-code"])
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.state());
        let asked = json!({
            "hook_event_name": "PreToolUse",
            "session_id": session,
            "cwd": self.root(),
            "tool_name": "Bash",
            "tool_input": {"command": format!("git commit --no-verify -m {mark}")},
        });
        let answer: Value = serde_json::from_slice(&support::told(hook, &asked).stdout).unwrap();
        assert!(
            answer["hookSpecificOutput"]["additionalContext"].is_string(),
            "no guard fired: {answer}"
        );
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
fn a_forgotten_sessions_words_are_in_no_file_of_the_state_directory_while_others_write_the_log() {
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
    for file in ["follow-ups/records.jsonl", "jobs/70.out"] {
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
    let on_disk = files_under(&checkout.projects());
    assert_eq!(on_disk.len(), 2, "the agent app keeps its own: {on_disk:?}");
}

#[test]
fn nothing_brings_a_forgotten_session_back_from_its_transcript() {
    let checkout = Checkout::with_everything_kept();
    checkout.forget(&["--session", OWNERS]);
    checkout.copy_calls(OWNERS);
    checkout.makes_a_call_a_guard_answers(OWNERS, MARK);
    let collected = checkout.collect();
    assert_eq!(
        (&collected["added"], &collected["left_out_on_request"]),
        (&json!(0), &json!(1))
    );
    checkout.forget(&["--session", LANES]);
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
fn a_dry_run_says_what_would_go_and_removes_nothing() {
    let checkout = Checkout::with_everything_kept();
    let kept = checkout.kept();
    let would = checkout.forget(&["--all", "--dry-run"]);
    assert_eq!(would["sessions"], json!([OTHER, LANES, OWNERS]));
    assert_eq!(checkout.kept(), kept);
    assert!(!checkout.state().join(lane::FORGOTTEN_DIR).exists());
    let mut did = checkout.forget(&["--all"]);
    did["dry_run"] = json!(true);
    assert_eq!(did, would);
    for mark in [MARK, OTHERS_MARK] {
        assert_eq!(checkout.files_with(mark), [""; 0]);
    }
}

#[test]
fn a_session_goes_by_age_only_when_nothing_recent_is_kept_of_it() {
    let checkout = Checkout::with_everything_kept();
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
}

#[test]
fn what_is_kept_is_listed_by_place_and_goes_by_itself_only_where_a_factory_says_so() {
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
            ("copied-calls", 3, false),
            ("logged-words", 0, true),
            ("session-output", 1, false),
            ("prompts", 0, true),
            ("follow-ups", 2, true),
            ("readings", 0, false)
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
}

#[test]
fn a_session_nobody_knows_is_refused_with_where_to_look() {
    let checkout = Checkout::new();
    let refused = checkout.refuses_to_forget(&["--session", "nobody"]);
    assert!(refused.contains("facts list"), "{refused}");
    assert!(!checkout.state().join(lane::FORGOTTEN_DIR).exists());
}

const PROMPTED: &str = "You are reviewing this work";
const STORE_OF_THE_UNITS_OWN_RECORDS: &str = wf::DATABASE_FILE;

struct Lanes {
    github: GitHub,
}

impl Lanes {
    fn whose_sessions_hand_in(script: &str) -> Lanes {
        let github = GitHub::with_a_ready_issue();
        github
            .world
            .workers_edit_by(&format!("echo hello >> greeting.txt\n{script}"));
        Lanes { github }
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

    fn bytes_kept_in(&self, place: &str) -> u64 {
        let kept = answers(self.facts(&["kept", "--json"]));
        let places = kept["places"].as_array().unwrap();
        let found = places.iter().find(|found| found["place"] == place);
        found.unwrap()["bytes"].as_u64().unwrap()
    }

    fn files_with(&self, mark: &str) -> Vec<String> {
        files_with(&self.state(), mark)
            .into_iter()
            .filter(|file| !file.starts_with(STORE_OF_THE_UNITS_OWN_RECORDS))
            .collect()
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
fn a_launched_sessions_prompt_and_report_are_in_no_file_but_the_store_once_it_is_forgotten() {
    let lanes = Lanes::whose_sessions_hand_in(&format!("report='made it say {OTHERS_MARK}'"));
    lanes.github.world.next_review_finds(MARK);
    lanes.github.works_the_issue();
    lanes.github.another_change_lands();
    lanes.github.lands_what_is_finished();
    assert_eq!(lanes.events_with(MARK), ["job.launched", "os.run"]);
    assert_eq!(lanes.events_with(PROMPTED), ["job.launched", "os.run"]);
    assert!(
        lanes.events_with(OTHERS_MARK).is_empty(),
        "git's messages are left out of the log"
    );
    for mark in [MARK, PROMPTED] {
        let before = lanes.files_with(mark);
        for place in [lane::PROMPTS_DIR, "log.db"] {
            assert!(
                before.iter().any(|file| file.starts_with(place)),
                "{before:?}"
            );
        }
    }
    let launched = support::logged(&lanes.state(), "job.launched").len();
    let found_it = &lanes.ended("review.ended")[0];

    lanes.forgets(found_it);

    for mark in [MARK, PROMPTED, OTHERS_MARK] {
        assert_eq!(lanes.files_with(mark), [""; 0], "{mark}");
    }
    for place in ["logged-words", "prompts"] {
        assert_eq!(lanes.bytes_kept_in(place), 0, "{place}");
    }
    let left = support::logged(&lanes.state(), "job.launched");
    assert_eq!(left.len(), launched, "when each job ran stays");
}

#[test]
fn what_a_session_that_did_not_finish_handed_in_leaves_the_log_too() {
    std::thread::scope(|tests| {
        for (outcome, logged) in [
            ("cant", vec!["transition"]),
            ("hands-back", vec!["transition"]),
        ] {
            tests.spawn(move || {
                let lanes = Lanes::whose_sessions_hand_in(&format!(
                    "outcome={outcome}\nreport='no greeting fits {MARK}'"
                ));
                lanes.works_once();
                assert_eq!(lanes.events_with(MARK), logged, "{outcome}");
                lanes.forgets(&lanes.ended("session.ended")[0]);
                assert_eq!(lanes.files_with(MARK), [""; 0], "{outcome}");
            });
        }
    });
}

#[test]
fn a_session_whose_unit_waits_for_the_owners_answer_keeps_its_question() {
    let lanes =
        Lanes::whose_sessions_hand_in(&format!("outcome=needs\nreport='which greeting, {MARK}?'"));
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
}

#[test]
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
    checkout.log(|| {
        let run = tracing::info_span!("run", unit, attempt);
        let _run = run.enter();
        let step = tracing::info_span!("step", unit, attempt, seq = 3, kind = "session");
        step.in_scope(|| {
            tracing::info!(name: "worker.selected", unit, attempt, job = LANES_JOB, session = LANES, "worker.selected");
            tracing::debug!(name: "os.run", command = format!("systemd-run --user -- claude -- {MARK}"), code = 0, "os.run");
            tracing::info!(name: "job.refused", argv = format!("[\"claude\", \"{MARK}\"]"), why = "no room", "job.refused");
        });
        tracing::debug!(name: "git.run", args = format!("commit -q -m unit 1: Greet\n\n{MARK}"), code = 0, "git.run");
        tracing::debug!(name: "gh.run", args = format!("pr edit 6 --body {MARK}"), code = 0, "gh.run");
        tracing::debug!(name: "git.run", args = "rev-parse HEAD", code = 0, "git.run");
        tracing::debug!(name: "os.run", command = "systemctl --user stop wf-70", code = 0, "os.run");
        tracing::info!(name: "transition", machine = "unit", id = unit, to = "blocked", note = format!("can't: {MARK}"), "transition");
    });
    checkout.log(|| {
        tracing::info!(name: "job.launched", machine = "job", id = LANES_JOB, argv = format!("[\"claude\", \"{MARK}\"]"), dir = "/work", "job.launched");
        tracing::info!(name: "job.launched", machine = "job", id = 71, argv = "[\"make\"]", "job.launched");
        tracing::info!(name: "question.added", question = 5, title = format!("which {MARK}?"), asked_by_unit = unit, asked_by_attempt = attempt, "question.added");
        tracing::debug!(name: "owner.acted", action = "answer", question = 5, title = format!("which {MARK}?"), "owner.acted");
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
}
