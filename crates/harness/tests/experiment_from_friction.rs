#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
use serde_json::{Value, json};
use test_services::command_in_world;
use tracing_subscriber::layer::SubscriberExt;

const HOME_PATH: &str = "/home/made-up/checks.log";
const WITH_THE_FRICTION: [(i64, i64); 6] = [(1, 1), (1, 2), (2, 4), (3, 5), (4, 7), (4, 8)];
const WITHOUT_IT: [(i64, i64); 3] = [(1, 3), (5, 6), (5, 9)];
const PERIOD: &str = "1970-01-01T00:00:01Z..1970-01-01T00:00:10Z";

struct Factory {
    checkout: tempfile::TempDir,
}

impl Factory {
    fn new() -> Factory {
        let checkout = tempfile::tempdir().unwrap();
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(checkout.path())
            .status()
            .unwrap();
        assert!(init.success());
        Factory { checkout }
    }

    fn with_friction() -> Factory {
        Factory::with_friction_and_logged_again(&[])
    }

    fn with_friction_and_logged_again(jobs: &[i64]) -> Factory {
        let times = |job: i64| 1 + usize::from(jobs.contains(&job));
        let factory = Factory::new();
        let state = factory.state();
        std::fs::create_dir(&state).unwrap();
        for title in ["One", "Two", "Three", "Four", "Five"] {
            wf::add_unit(&state, title, "", "issue").unwrap();
        }
        let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
            panic!("{error}")
        })
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            for (unit, job) in WITH_THE_FRICTION {
                for _ in 0..times(job) {
                    logs_session(unit, job, &format!("just check > {HOME_PATH}"));
                }
            }
            for (unit, job) in WITHOUT_IT {
                for _ in 0..times(job) {
                    logs_session(unit, job, "git status");
                }
            }
        });
        drop(guard);
        Connection::open(wf::log_path(&state))
            .unwrap()
            .execute(
                "UPDATE event SET at = json_extract(fields, '$.job') * 1000000
                 WHERE json_extract(fields, '$.job') IS NOT NULL",
                [],
            )
            .unwrap();
        factory
    }

    fn state(&self) -> PathBuf {
        self.checkout.path().join(".wf")
    }

    fn record(&self, id: &str) -> PathBuf {
        self.checkout.path().join(format!("experiments/{id}.toml"))
    }

    fn runs(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_wfactory"), &self.state())
            .args(args)
            .current_dir(self.checkout.path())
            .env("WF_STATE_DIR", self.state())
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .env_remove("WFACTORY_CHOSEN_TESTS")
            .env_remove("WFACTORY_SECOND_ARM")
            .env_remove("WFACTORY_SECOND_ARM_SHARE")
            .output()
            .unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let output = self.runs(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(&[&["--json"], args].concat())).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.runs(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn friction(&self) -> String {
        let listed = self.json(&["friction", "list"]);
        let most_widespread = &listed["friction"][0];
        assert_eq!(most_widespread["title"], "just check ><path>");
        most_widespread["name"].as_str().unwrap().to_owned()
    }

    fn counts_in_the_period_of_the_baseline(&self, friction: &str) -> [Value; 3] {
        let compared = self.json(&[
            "friction",
            "compare",
            friction,
            "--before",
            PERIOD,
            "--after",
            "2000-01-01..2000-01-02",
        ]);
        ["sessions", "sessions_judged", "units"].map(|count| compared["before"][count].clone())
    }
}

fn logs_session(unit: i64, job: i64, command: &str) {
    let transcript = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": command}}
    ]}})
    .to_string();
    lane::log_session_ended(&lane::SessionEnded {
        unit: tracker::UnitId(unit),
        attempt: 1,
        effect: job,
        job: jobs::JobId(job),
        workspace: Path::new("/w"),
        submit_command: &[],
        said: &lane::Said::Silent,
        transcript: &lane::parse_stream_json(&transcript),
    });
}

fn six_of_nine(friction: &str) -> String {
    format!(
        "{friction} in 6 of 9 judged sessions across 4 units, among the sessions that ended in {PERIOD}"
    )
}

fn new<'a>(name: &'a str, friction: &'a str) -> [&'a str; 8] {
    [
        "experiment",
        "new",
        "--name",
        name,
        "--goal",
        "#12",
        "--from-friction",
        friction,
    ]
}

#[test]
fn the_baseline_holds_the_friction_its_counts_and_the_period_and_the_change_is_left_open() {
    let factory = Factory::with_friction();
    let friction = factory.friction();
    let record = factory.json(&new("fewer lookups", &friction));
    assert_eq!(record["friction"], friction.as_str());
    assert_eq!(
        record["question"],
        format!("Does one change reduce the friction {friction}?")
    );
    assert_eq!(record["baseline"], six_of_nine(&friction));
    assert!(record.get("change").is_none(), "{record}");
    assert_eq!(record["status"], "open");

    assert_eq!(
        factory.counts_in_the_period_of_the_baseline(&friction),
        [6, 9, 4],
        "the period in the baseline finds the same sessions again"
    );
}

#[test]
fn a_session_logged_twice_after_a_crash_counts_once_in_the_baseline() {
    let last_with_the_friction = 8;
    let last_of_all = 9;
    let factory =
        Factory::with_friction_and_logged_again(&[1, last_with_the_friction, last_of_all]);
    let friction = factory.friction();
    let record = factory.json(&new("fewer lookups", &friction));
    assert_eq!(record["baseline"], six_of_nine(&friction));
    assert_eq!(
        factory.counts_in_the_period_of_the_baseline(&friction),
        [6, 9, 4]
    );
}

#[test]
fn the_record_holds_no_call_and_the_whole_friction_record_is_refused_as_a_baseline() {
    let factory = Factory::with_friction();
    let friction = factory.friction();
    let whole = factory.says(&["friction", "show", &friction]);
    assert!(whole.contains(HOME_PATH), "{whole}");
    factory.says(&new("fewer lookups", &friction));
    let path = factory.record("E-001");
    let written = std::fs::read_to_string(&path).unwrap();
    for part in [HOME_PATH, "just check"] {
        assert!(!written.contains(part), "{part}: {written}");
    }
    let copied = factory.refuses(&[
        "experiment",
        "start",
        "E-001",
        "--baseline",
        &whole,
        "--change",
        "one offered job",
        "--session-budget",
        "12",
        "--stop-rule",
        "stop after two failures",
    ]);
    assert!(copied.contains(HOME_PATH), "{copied}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
}

#[test]
fn a_second_experiment_on_a_friction_is_refused_until_it_says_how_it_follows_from_the_first() {
    let factory = Factory::with_friction();
    let friction = factory.friction();
    factory.says(&new("fewer lookups", &friction));
    let second = new("fewer lookups still", &friction);
    let refused = factory.refuses(&second);
    for part in ["fewer lookups (E-001)", &friction, "--extends E-001"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert!(!factory.record("E-002").exists());
    let related = factory.json(&[&second[..], &["--extends", "E-001"]].concat());
    assert_eq!(
        related["parent"],
        json!({"id": "E-001", "relation": "extends"})
    );
}

#[test]
fn a_friction_that_matches_nothing_is_refused_with_the_known_ones_and_writes_nothing() {
    let factory = Factory::with_friction();
    let friction = factory.friction();
    for unknown in [
        "command:00000000",
        "detour:check-rerun-unchanged",
        "lookups",
    ] {
        let refused = factory.refuses(&new("fewer lookups", unknown));
        for part in [unknown, &friction, "just check", "git status"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
    assert!(!factory.checkout.path().join("experiments").exists());
}

#[test]
fn a_question_and_a_friction_are_not_given_together() {
    let factory = Factory::new();
    let both = [
        &new("fewer lookups", "command:00000000")[..],
        &["--question", "Does it help?"],
    ]
    .concat();
    let refused = factory.refuses(&both);
    assert!(refused.contains("cannot be used with"), "{refused}");
}
