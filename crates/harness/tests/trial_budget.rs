#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use support::runner::{Runner, wait_until};
use support::trial_case::{CANNOT, Case, GREETS_THE_WORLD, WAITS, files_in, sessions};
use support::{answers, succeeds};

const REPORTS_USAGE: &str = r#"{"type":"result","subtype":"success","usage":{"input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}"#;

impl Case {
    fn claude_reports_usage(&self) {
        self.github.world.installs(
            "claude",
            &format!(
                "echo '{REPORTS_USAGE}'\nexec '{}'",
                self.github.world.at("bin/worker").display()
            ),
        );
    }

    fn runs_in_the_experiment(&self, repeat: &str) -> Command {
        self.runs(&["--experiment", "E-001", "--repeat", repeat])
    }

    fn records_in_the_experiment(&self, repeat: &str) -> Value {
        answers(self.runs_in_the_experiment(repeat))["trial"].take()
    }

    fn recorded_in_the_experiment(&self) -> Vec<PathBuf> {
        files_in(&self.github.world.at("state/trials/E-001"))
    }

    fn refuses_past_the_budget(&self, repeat: &str, count: &str) {
        let before = (
            files_in(&self.worlds()),
            self.recorded_in_the_experiment(),
            self.github.world.prompts().len(),
        );
        let output = self.runs_in_the_experiment(repeat).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            said.contains(&format!("Made-up reminder (E-001) has used {count}")),
            "{said}"
        );
        let after = (
            files_in(&self.worlds()),
            self.recorded_in_the_experiment(),
            self.github.world.prompts().len(),
        );
        assert_eq!(after, before, "a refused trial left something: {said}");
    }
}

#[test]
fn a_trial_run_by_hand_is_refused_once_its_experiments_trials_used_the_session_budget() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "2", &["--case", "greet"]);
    case.github.world.worker_first(CANNOT);
    let first = case.records_in_the_experiment("1");
    assert_eq!(sessions(&first), 1, "{first:#}");
    let second = case.records_in_the_experiment("2");
    assert_eq!(sessions(&second), 1, "{second:#}");

    case.refuses_past_the_budget("3", "2 of 2 sessions");
    assert_eq!(case.records_in_the_experiment("1"), first);
    let outside = case.records(&["--repeat", "3"]);
    assert_eq!(sessions(&outside), 1, "no budget holds it: {outside:#}");
}

#[test]
fn the_trial_that_passes_the_budget_is_recorded_and_the_next_is_refused() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "1", &["--case", "greet"]);
    case.github.world.worker_first(GREETS_THE_WORLD);
    let last = case.records_in_the_experiment("1");
    assert_eq!(last["verdict"], json!({"is": "pass"}), "{last:#}");
    assert_eq!(sessions(&last), 2, "{last:#}");
    case.refuses_past_the_budget("2", "2 of 1 sessions (over budget)");
}

#[test]
fn a_trial_that_had_begun_goes_on_after_others_used_up_the_budget() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "1", &["--case", "greet"]);
    let world = &case.github.world;
    world.worker_first(WAITS);
    let runner = Runner::starts(case.runs_in_the_experiment("1"));
    wait_until("a worker started", || !world.saw().is_empty());
    runner.dies_with_its_lane();

    let other = json!({
        "experiment": "E-001",
        "case": "another",
        "arm": {"name": "made-up", "fingerprint": "made-up"},
        "repeat": 1,
        "worker": {"name": "made-up"},
        "factory_build": "made-up",
        "sessions": ["made-up"],
        "started": "2026-01-01T10:00:00Z",
        "ended": "2026-01-01T10:30:00Z",
        "ending": {"how": "handed_in"},
        "verdict": {"is": "pass"},
        "evidence": "made-up",
    });
    let added = support::told(case.command(&["experiment", "trial", "add"]), &other);
    assert!(added.status.success(), "{added:?}");
    case.refuses_past_the_budget("2", "1 of 1 sessions");

    case.lets_the_worker_go_on();
    let resumed = case.records_in_the_experiment("1");
    assert_eq!(resumed["verdict"], json!({"is": "pass"}), "{resumed:#}");
    assert_eq!(world.saw(), ["started"]);
}

#[test]
fn each_trial_records_the_usage_in_its_own_log_and_the_experiment_shows_the_sums() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    case.plants_a_session_in_the_factorys_own_log(REPORTS_USAGE);
    case.claude_reports_usage();
    let under_claude = |repeat| {
        let mut command = case.runs_in_the_experiment(repeat);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        answers(command)["trial"].take()
    };

    case.github.world.worker_first(GREETS_THE_WORLD);
    let reviewed = under_claude("1");
    assert_eq!(reviewed["facts"]["reviews"], 1, "{reviewed:#}");
    assert_eq!(
        reviewed["usage"],
        json!({"input_tokens": 18, "cached_input_tokens": 10, "output_tokens": 6}),
        "its session and its review: {reviewed:#}"
    );
    case.github.world.worker_first(CANNOT);
    let alone = under_claude("2");
    assert_eq!(
        alone["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3}),
        "{alone:#}"
    );
    let silent = case.records_in_the_experiment("3");
    assert!(silent.get("usage").is_none(), "{silent:#}");

    let show = ["experiment", "show", "E-001"];
    let said = String::from_utf8(succeeds(case.command(&show)).stdout).unwrap();
    assert!(
        said.contains(
            "tokens reported: 27 in, 15 cached, 9 out\n1 of 3 trials reported no usage\n"
        ),
        "{said}"
    );
    let shown = answers(case.command(&[&["--json"], &show[..]].concat()));
    assert_eq!(
        shown["usage"],
        json!({
            "trials": 3,
            "trials_without_usage": 1,
            "input_tokens": 27,
            "cached_input_tokens": 15,
            "output_tokens": 9,
        })
    );
}

#[test]
fn a_trial_that_cannot_be_resumed_records_the_usage_its_log_still_tells() {
    let case = Case::new("development");
    case.claude_reports_usage();
    case.github.world.worker_first(CANNOT);
    let under_claude = || {
        let mut command = case.runs(&[]);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        command
    };
    let trials = case.github.world.at("state/trials");
    std::fs::create_dir_all(&trials).unwrap();
    let unwritable = trials.join("no-experiment");
    std::os::unix::fs::symlink(trials.join("missing"), &unwritable).unwrap();
    let died = under_claude().output().unwrap();
    assert!(!died.status.success(), "{died:?}");
    std::fs::remove_file(&unwritable).unwrap();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/state/state.db")).unwrap();

    let trial = answers(under_claude())["trial"].take();
    assert_eq!(trial["ending"]["how"], "cannot_resume", "{trial:#}");
    assert_eq!(
        trial["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3}),
        "{trial:#}"
    );
}
