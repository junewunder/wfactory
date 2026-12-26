#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::{Connection, params};
use support::{answers, git, make_an_empty_state, succeeds, wfactory};
use wf::{Value, json};

const GUIDE: &str = "guides/greet.md";
const LINTS: &str = "clippy.toml";
const CHECK: &str = "cargo xtask check";
const SLEEPS: &str = "sleep 60; wfactory job show 7";
const UNCHECKED: &str = "unchecked-last-edits";
const SLEEP_POLL: &str = "detour:sleep-poll";
const DRAFTED: &str = "guides/detour-sleep-poll.md";
const DRAFTED_WORDS: &str =
    "+++\ncue = \"This waits by hand.\"\ncommands = [\"sleep\"]\n+++\n\nWait with the job tool.\n";
const SLEEPS_NO_MORE: Lane = Lane {
    is_given_the_guide: true,
    ..USUAL
};
const SLEEPER: Lane = Lane {
    sleeps: true,
    ..USUAL
};

#[derive(Clone, Copy)]
struct Lane {
    model: &'static str,
    version: &'static str,
    checks: bool,
    reads: usize,
    tokens: u64,
    sleeps: bool,
    has_a_transcript: bool,
    is_given_the_guide: bool,
    day: u8,
}

const USUAL: Lane = Lane {
    model: "model-a",
    version: "1.0.0",
    checks: false,
    reads: 1,
    tokens: 100,
    sleeps: false,
    has_a_transcript: true,
    is_given_the_guide: false,
    day: 10,
};

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
    before: String,
    after: String,
    lanes: Vec<(String, Lane)>,
}

impl Checkout {
    fn new() -> Checkout {
        Checkout::where_lands(GUIDE, "Greet everyone.")
    }

    fn with_an_accepted_guide(piece: &str) -> Checkout {
        Checkout::where_lands(piece, DRAFTED_WORDS).accepts_on("2026-01-08")
    }

    fn accepts_on(self, day: &str) -> Checkout {
        let accepted = json!({
            "counted_in": "sessions", "seen_in": 9, "calls": 9, "calls_not_timed": 0, "waited_seconds": 600
        });
        let answer = improve::Answer::of(
            "accept".parse().unwrap(),
            day.parse().unwrap(),
            serde_json::from_value(accepted).unwrap(),
        );
        improve::Answers::default()
            .take(
                SLEEP_POLL,
                answer,
                &self.root(),
                &improve::CostBefore::never_read(),
            )
            .unwrap();
        self
    }

    fn where_lands(piece: &str, text: &str) -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join(".gitignore"), "/.wf\n").unwrap();
        make_an_empty_state(&root.join(".wf"));
        let before = lands(&root, "2026-01-01", LINTS, "");
        let after = lands(&root, "2026-01-10", piece, text);
        Checkout {
            dir,
            config: tempfile::tempdir().unwrap(),
            before,
            after,
            lanes: Vec::new(),
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn ran_before(mut self, count: usize, lane: Lane) -> Checkout {
        let commit = self.before.clone();
        self.lanes
            .extend((0..count).map(|_| (commit.clone(), lane)));
        self
    }

    fn ran_with_it(self, count: usize, lane: Lane) -> Checkout {
        let commit = self.after.clone();
        self.ran_at(&commit, count, lane)
    }

    fn ran_at(mut self, commit: &str, count: usize, lane: Lane) -> Checkout {
        self.lanes
            .extend((0..count).map(|_| (commit.to_owned(), lane)));
        self
    }

    fn logged(self) -> Checkout {
        self.logged_from(1)
    }

    fn logged_from(self, first: i64) -> Checkout {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, || {
            for (n, (commit, lane)) in (first..).zip(&self.lanes) {
                self.log_a_session(n, commit, lane);
            }
        });
        drop(guard);
        self
    }

    fn log_a_session(&self, unit: i64, commit: &str, lane: &Lane) {
        let session = format!("session-{unit:03}");
        let work_tree = lane::work_tree(&self.state(), wf::UnitId(unit), 1);
        let job = 100 + unit;
        tracing::info!(
            name: "worker.selected",
            unit, attempt = 1, effect = unit, job, session, provider = "claude",
            commit, uncommitted_files = "[]", "worker.selected"
        );
        let command = if lane.sleeps { SLEEPS } else { "ls" };
        lane::log_session_ended(&lane::SessionEnded {
            unit: wf::UnitId(unit),
            attempt: 1,
            effect: unit,
            job: jobs::JobId(job),
            workspace: &work_tree,
            submit_command: &[],
            said: &lane::Said::Cant {
                why: String::from("no greeting fits"),
                session: serde_json::from_value(json!({"id": session})).unwrap(),
            },
            transcript: &lane::Transcript {
                provider: String::from("claude"),
                reported_model: Some(lane.model.to_owned()),
                tools: vec![lane::ToolCall {
                    name: String::from("Bash"),
                    input: command.to_owned(),
                    ..lane::ToolCall::default()
                }],
                ..lane::Transcript::default()
            },
        });
        if lane.is_given_the_guide {
            tracing::info!(
                name: "guide.delivered", session, guide = "detour-sleep-poll", "guide.delivered"
            );
        }
        if lane.has_a_transcript {
            let folder = self
                .config
                .path()
                .join(lane::PROJECTS_DIR)
                .join(lane::project_dir_name(&work_tree));
            std::fs::create_dir_all(&folder).unwrap();
            let text = transcript(&session, &work_tree, lane);
            std::fs::write(folder.join(format!("{session}.jsonl")), text).unwrap();
        }
    }

    fn improve(&self, args: &[&str]) -> Command {
        self.command("improve", args)
    }

    fn accepted(&self) -> Value {
        answers(self.improve(&["list", "--json"]))["accepted"][0].clone()
    }

    fn kept(&self) -> String {
        std::fs::read_to_string(self.root().join(improve::FILE)).unwrap()
    }

    fn facts(&self, args: &[&str]) -> Command {
        self.command("facts", args)
    }

    fn command(&self, name: &str, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .arg(name)
            .args(args)
            .current_dir(self.dir.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn compared(&self, measures: &[&str], how: &[&str]) -> Command {
        let mut args = vec!["before-after", GUIDE, "--since", "36500d"];
        args.extend(measures.iter().flat_map(|measure| ["--measure", measure]));
        args.extend(how);
        self.facts(&args)
    }

    fn report(&self, measures: &[&str]) -> Value {
        answers(self.compared(measures, &["--json"]))
    }

    fn words(&self, measures: &[&str]) -> String {
        String::from_utf8(succeeds(self.compared(measures, &[])).stdout).unwrap()
    }
}

fn lands(root: &Path, day: &str, file: &str, text: &str) -> String {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(root, &["add", "--all"]);
    commits_on(root, day, &["commit", "-q", "-m", "land"])
}

fn lands_by_a_merge(root: &Path, day: &str, file: &str, text: &str) -> [String; 2] {
    git(root, &["checkout", "-q", "-b", "work"]);
    let on_the_branch = lands(root, day, file, text);
    git(root, &["checkout", "-q", "main"]);
    let merge = ["merge", "-q", "--no-ff", "-m", "merge", "work"];
    [on_the_branch, commits_on(root, day, &merge)]
}

fn commits_on(root: &Path, day: &str, args: &[&str]) -> String {
    let mut commit = Command::new("git");
    commit
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_COMMITTER_DATE", format!("{day}T12:00:00Z"))
        .current_dir(root);
    succeeds(commit);
    git(root, &["rev-parse", "HEAD"])
}

#[allow(clippy::disallowed_methods)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn starts_with_an_empty_input(state: &Path, name: &str) {
    let ended = now().as_millisecond();
    let input = json!({"name": name}).to_string();
    let result = json!({"gathered": "content", "content": "{}"}).to_string();
    let store = Connection::open(state.join(wf::DATABASE_FILE)).unwrap();
    for unit in 1..=5 {
        wf::add_unit(state, "one", "", "issue").unwrap();
        for seq in 0..6 {
            store
                .execute(
                    "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                     VALUES (?1, 1, ?2, 'gather', ?3, ?4)",
                    params![unit, seq, input, ended],
                )
                .unwrap();
        }
    }
    store
        .execute(
            "UPDATE effect SET result = ?1, ended_at = ?2",
            params![result, ended],
        )
        .unwrap();
}

fn transcript(session: &str, work_tree: &Path, lane: &Lane) -> String {
    let read = ("Read", json!({"file_path": work_tree.join("src/a.rs")}));
    let edit = json!({
        "file_path": work_tree.join("src/a.rs"), "old_string": "a", "new_string": "b"
    });
    let mut calls = vec![read; lane.reads];
    calls.push(("Edit", edit));
    if lane.checks {
        calls.push(("Bash", json!({"command": CHECK})));
    }
    let mut lines = vec![json!({"type": "user", "message": {"content": "greet"}})];
    for (n, (tool, input)) in calls.iter().enumerate() {
        let id = format!("c{n}");
        lines.push(json!({"type": "assistant", "message": {
            "id": format!("r{n}"), "model": lane.model, "stop_reason": "tool_use",
            "usage": {"input_tokens": 0, "output_tokens": 0},
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
        }}));
        lines.push(json!({
            "type": "user",
            "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": false, "content": "fine"}
            ]},
            "toolUseResult": {"stdout": "fine", "stderr": "", "interrupted": false}
        }));
    }
    lines.push(json!({"type": "assistant", "message": {
        "id": "last", "model": lane.model, "stop_reason": "end_turn",
        "usage": {"input_tokens": lane.tokens, "output_tokens": 1},
        "content": [{"type": "text", "text": "Done."}]
    }}));
    lines
        .into_iter()
        .enumerate()
        .map(|(n, mut line)| {
            line["uuid"] = json!(format!("line-{n}"));
            line["sessionId"] = json!(session);
            line["version"] = json!(lane.version);
            line["cwd"] = json!(work_tree);
            line["entrypoint"] = json!("sdk-cli");
            line["timestamp"] = json!(format!(
                "2026-01-{:02}T00:{:02}:{:02}Z",
                lane.day,
                n / 60,
                n % 60
            ));
            format!("{line}\n")
        })
        .collect()
}

fn verdict(report: &Value) -> Value {
    report["looked"][0]["verdict"].clone()
}

#[test]
fn a_gain_on_the_day_the_model_changed_too_cannot_be_told_from_the_models() {
    let checkout = Checkout::new()
        .ran_before(12, USUAL)
        .ran_with_it(
            12,
            Lane {
                model: "model-b",
                checks: true,
                ..USUAL
            },
        )
        .logged();
    let words = checkout.words(&[UNCHECKED]);
    for said in [
        "verdict: cannot tell: the model changed too\n",
        "before: 12 of 12 sessions (100%)",
        "with it: 0 of 12 sessions (0%)",
        "model by sessions: before model-a (12); with it model-b (12)",
    ] {
        assert!(
            format!("{words}\n").contains(said),
            "{said:?} is not in: {words}"
        );
    }
    let report = checkout.report(&[UNCHECKED]);
    assert_eq!(
        verdict(&report),
        json!({"cannot_tell": {"reason": "changed_too", "what": ["model"]}})
    );
}

#[test]
fn both_models_on_both_sides_are_compared_within_each_model() {
    let other = Lane {
        model: "model-b",
        ..USUAL
    };
    let checked = |lane| Lane {
        checks: true,
        ..lane
    };
    let checkout = Checkout::new()
        .ran_before(6, USUAL)
        .ran_before(6, other)
        .ran_with_it(6, checked(USUAL))
        .ran_with_it(6, checked(other))
        .logged();
    let report = checkout.report(&[UNCHECKED]);
    assert_eq!(verdict(&report), json!("better"), "{report}");
    let looked = &report["looked"][0];
    assert_eq!(looked["compared_within_each"], json!(["model"]));
    let models: Vec<&Value> = looked["alike"]
        .as_array()
        .unwrap()
        .iter()
        .map(|alike| &alike["what"]["model"])
        .collect();
    assert_eq!(models, ["model-a", "model-b"]);
}

#[test]
fn a_difference_within_chance_gives_the_sessions_that_would_show_it() {
    let checked = Lane {
        checks: true,
        ..USUAL
    };
    let checkout = Checkout::new()
        .ran_before(6, USUAL)
        .ran_before(4, checked)
        .ran_with_it(5, USUAL)
        .ran_with_it(5, checked)
        .logged();
    let report = checkout.report(&[UNCHECKED]);
    assert_eq!(verdict(&report), json!("no_clear_difference"), "{report}");
    let needed = &report["looked"][0]["sessions_that_would_show_it"];
    assert!(needed.as_u64().unwrap() > 100, "{needed}");
    let words = checkout.words(&[UNCHECKED]);
    assert!(
        words.contains(&format!("no clear difference: about {needed} sessions")),
        "{words}"
    );
}

#[test]
fn every_measure_looked_at_for_the_change_is_counted_those_of_earlier_runs_too() {
    let quicker = Lane {
        reads: 2,
        tokens: 900,
        ..USUAL
    };
    let checkout = Checkout::new()
        .ran_before(9, Lane { reads: 5, ..USUAL })
        .ran_with_it(9, quicker)
        .logged();
    let report = checkout.report(&["calls-before-first-edit", "tokens"]);
    assert_eq!(report["measures_looked_at"], 2);
    let looked: Vec<(&Value, &Value, &Value, &Value)> = report["looked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|looked| {
            let value = |side: &str| &looked[side]["value"];
            (
                &looked["measure"],
                &looked["verdict"],
                value("before"),
                value("after"),
            )
        })
        .collect();
    assert_eq!(
        looked,
        [
            (
                &json!("calls-before-first-edit"),
                &json!("better"),
                &json!(5.0),
                &json!(2.0)
            ),
            (
                &json!("tokens"),
                &json!("worse"),
                &json!(101.0),
                &json!(901.0)
            ),
        ]
    );
    let words = checkout.words(&[UNCHECKED, "tokens"]);
    assert!(
        words.contains("measures looked at for this change, in all: 3, of them 2 now"),
        "{words}"
    );
}

#[test]
fn a_friction_is_compared_and_sessions_with_unknown_facts_are_counted_with_the_reason() {
    let sleeps = Lane {
        sleeps: true,
        ..USUAL
    };
    let gone = Lane {
        has_a_transcript: false,
        ..USUAL
    };
    let checkout = Checkout::new()
        .ran_before(10, sleeps)
        .ran_with_it(10, USUAL)
        .ran_with_it(2, gone)
        .logged();
    let opened = checkout
        .config
        .path()
        .join(lane::PROJECTS_DIR)
        .join(lane::project_dir_name(&checkout.root()));
    std::fs::create_dir_all(&opened).unwrap();
    std::fs::write(
        opened.join("opened.jsonl"),
        transcript("opened", &checkout.root(), &USUAL),
    )
    .unwrap();
    let report = checkout.report(&[SLEEP_POLL, "tokens"]);
    assert_eq!(verdict(&report), json!("better"), "{report}");
    assert_eq!(
        (
            &report["sessions"],
            &report["sessions_before"],
            &report["sessions_after"]
        ),
        (&json!(23), &json!(10), &json!(12))
    );
    assert_eq!(
        report["on_neither_side"],
        json!({"its harness is unknown: nothing recorded the commit it started at": 1})
    );
    assert_eq!(
        report["looked"][1]["not_counted"],
        json!([{
            "why": "its transcript is gone or in a folder not given", "before": 0, "after": 2
        }])
    );
}

#[test]
fn a_piece_that_is_not_there_or_a_measure_that_is_none_says_what_to_give() {
    let checkout = Checkout::new();
    for (args, said) in [
        (["guides/great.md", "tokens"], GUIDE),
        ([GUIDE, "speed"], "unchecked-last-edits"),
    ] {
        let output = checkout
            .facts(&[
                "before-after",
                args[0],
                "--since",
                "36500d",
                "--measure",
                args[1],
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let words = String::from_utf8(output.stderr).unwrap();
        assert!(words.contains(said), "{said:?} is not in: {words}");
    }
}

#[test]
fn an_accepted_piece_whose_pattern_vanished_worked_and_the_verdict_is_taken_once() {
    let mut checkout = Checkout::with_an_accepted_guide(DRAFTED)
        .ran_before(20, SLEEPER)
        .ran_with_it(19, SLEEPS_NO_MORE)
        .logged();
    let early = checkout.accepted();
    assert_eq!(early["verdict"], "too early", "{early}");
    assert_eq!(
        early["too_early"],
        format!("19 of 20 sessions ran with {DRAFTED} so far")
    );
    assert!(!checkout.kept().contains("found_"));

    checkout.lanes.clear();
    let mut checkout = checkout.ran_with_it(1, SLEEPS_NO_MORE).logged_from(40);
    let told = checkout.accepted();
    assert_eq!(told["verdict"], "worked", "{told}");
    let looked = &told["looked"];
    assert_eq!(looked["before"], json!({"sessions": 20, "judged": 20}));
    assert_eq!(looked["after"], json!({"sessions": 0, "judged": 20}));
    assert_eq!(looked["costs"]["words_each_time"], 5);
    assert_eq!(looked["costs"]["times"], 20);
    let kept = checkout.kept();

    checkout.lanes.clear();
    let checkout = checkout.ran_with_it(25, SLEEPER).logged_from(41);
    assert_eq!(checkout.accepted(), told);
    assert_eq!(checkout.kept(), kept);
    let again = answers(checkout.improve(&["look", SLEEP_POLL, "--json"]));
    assert_eq!(
        again["looked"]["after"],
        json!({"sessions": 25, "judged": 45})
    );
}

#[test]
fn a_piece_whose_pattern_had_already_stopped_has_no_clear_effect_and_is_offered_to_be_taken_out() {
    let on = |day, lane| Lane { day, ..lane };
    let checkout = Checkout::with_an_accepted_guide(DRAFTED)
        .ran_before(12, on(2, SLEEPER))
        .ran_before(12, on(6, USUAL))
        .ran_with_it(20, on(12, USUAL))
        .logged();
    let told = checkout.accepted();
    assert_eq!(told["verdict"], "no clear effect", "{told}");
    assert_eq!(
        told["looked"]["because"],
        "it had stopped before the piece was there"
    );
    let next = answers(checkout.improve(&["next", "--json"]));
    assert_eq!(next["take_out"]["id"], SLEEP_POLL, "{next}");
    assert_eq!(next["suggestion"], Value::Null);
    let out = answers(checkout.improve(&["take-out", SLEEP_POLL, "--json"]));
    let how = out["how"].as_str().unwrap();
    assert!(
        how.contains(&format!("experiment retire --title 'Take out {DRAFTED}'")),
        "{how}"
    );
    assert!(how.contains("add the guide to RETIRED"), "{how}");
    assert!(checkout.root().join(DRAFTED).exists());
    let next = answers(checkout.improve(&["next", "--json"]));
    assert_eq!(next["take_out"], Value::Null);
}

#[test]
fn what_cannot_be_told_stands_after_forty_sessions_and_is_not_asked_again() {
    let other = Lane {
        model: "model-b",
        ..USUAL
    };
    let elsewhere = "guides/waiting.md";
    let mut checkout = Checkout::with_an_accepted_guide(elsewhere)
        .ran_before(20, SLEEPER)
        .ran_with_it(39, other)
        .logged();
    let early = checkout.accepted();
    let why = early["too_early"].as_str().unwrap();
    assert!(why.contains("--piece PATH"), "{why}");
    let look = ["look", SLEEP_POLL, "--piece", elsewhere, "--json"];
    let early = answers(checkout.improve(&look));
    let why = early["too_early"].as_str().unwrap();
    assert!(why.contains("since the model changed too"), "{why}");

    checkout.lanes.clear();
    let checkout = checkout.ran_with_it(1, other).logged_from(60);
    let told = checkout.accepted();
    assert_eq!(told["verdict"], "no clear effect", "{told}");
    assert_eq!(
        told["looked"]["because"],
        "whether it helped cannot be told: the model changed too"
    );
    let kept = checkout.kept();
    assert_eq!(checkout.accepted(), told);
    assert_eq!(checkout.kept(), kept);
}

#[test]
fn a_pattern_that_paused_and_came_back_with_the_piece_waits_for_the_forty_sessions() {
    let on = |day, lane| Lane { day, ..lane };
    let checkout = Checkout::with_an_accepted_guide(DRAFTED)
        .ran_before(12, on(2, SLEEPER))
        .ran_before(12, on(6, USUAL))
        .ran_with_it(12, on(12, SLEEPER))
        .ran_with_it(8, on(12, USUAL))
        .logged();
    let early = checkout.accepted();
    assert_eq!(early["verdict"], "too early", "{early}");
    let why = early["too_early"].as_str().unwrap();
    assert!(why.contains("no clear effect yet"), "{why}");
}

#[test]
fn a_piece_in_a_file_that_was_there_is_judged_from_the_commit_that_brought_it() {
    let checkout = Checkout::where_lands(GUIDE, DRAFTED_WORDS).accepts_on("2026-01-11");
    let root = checkout.root();
    let reworded = format!("{DRAFTED_WORDS}\nGreet everyone.\n");
    let unrelated = lands(&root, "2026-01-12", GUIDE, &reworded);
    let with_the_piece = format!("{reworded}\nNever sleep.\n");
    let [on_the_branch, brought] = lands_by_a_merge(&root, "2026-01-14", GUIDE, &with_the_piece);
    let checkout = checkout
        .ran_with_it(12, SLEEPER)
        .ran_at(&unrelated, 20, SLEEPER)
        .ran_at(&brought, 20, USUAL)
        .logged();

    let look = ["look", SLEEP_POLL, "--json", "--piece", GUIDE];
    let early = answers(checkout.improve(&look));
    assert_eq!(early["verdict"], "too early", "{early}");
    let why = early["too_early"].as_str().unwrap();
    for named in ["--commit COMMIT", &brought[..9], &unrelated[..9]] {
        assert!(why.contains(named), "{named:?} is not in: {why}");
    }
    assert_eq!(checkout.accepted()["too_early"], why);

    let kept = checkout.kept();
    let in_commit = |commit: &str| {
        let mut asked = checkout.improve(&look);
        asked.args(["--commit", commit]);
        asked
    };
    let refused = in_commit(&on_the_branch).output().unwrap();
    assert!(!refused.status.success());
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(said.contains(&brought[..9]), "{said}");
    assert_eq!(checkout.kept(), kept);

    let told = answers(in_commit(&brought[..9]));
    assert_eq!(told["verdict"], "worked", "{told}");
    let looked = &told["looked"];
    assert_eq!(looked["commit"], brought);
    assert_eq!(looked["before"], json!({"sessions": 32, "judged": 32}));
    assert_eq!(looked["after"], json!({"sessions": 0, "judged": 20}));
    assert_eq!(answers(checkout.improve(&look))["looked"], *looked);

    let out = answers(checkout.improve(&["take-out", SLEEP_POLL, "--json"]));
    let how = out["how"].as_str().unwrap();
    assert!(how.contains("--text TEXT"), "{how}");
    assert!(!how.contains("RETIRED"), "{how}");
    let shows = ["show", "--first-parent", &brought, "--", GUIDE];
    assert!(how.contains(&format!("git {}", shows.join(" "))), "{how}");
    let shown = git(&root, &shows);
    assert!(shown.contains("+Never sleep."), "{shown}");
    assert!(!shown.contains("+Greet everyone."), "{shown}");
}

#[test]
fn the_draft_for_an_empty_input_is_found_once_it_landed_under_the_name_accept_gave_it() {
    let checkout = Checkout::new();
    let root = checkout.root();
    starts_with_an_empty_input(&checkout.state(), "ledger.md");
    let next = answers(checkout.improve(&["next", "--json"]));
    let id = next["suggestion"]["id"].as_str().unwrap();
    assert!(id.starts_with("empty-input:"), "{id}");
    let accepted = answers(checkout.improve(&["accept", id, "--json"]));
    let draft = Path::new(accepted["draft"].as_str().unwrap());
    assert!(!checkout.kept().contains("ledger"), "{}", checkout.kept());

    let name = draft.file_name().unwrap().to_str().unwrap();
    let piece = format!("crates/harness/src/chosen_tests/{name}");
    std::fs::create_dir_all(root.join(&piece).parent().unwrap()).unwrap();
    std::fs::rename(draft, root.join(&piece)).unwrap();
    git(&root, &["add", &piece]);
    git(&root, &["commit", "-q", "-m", "land the draft"]);
    assert_eq!(
        checkout.accepted()["too_early"],
        format!("0 of 20 sessions ran with {piece} so far")
    );
}
