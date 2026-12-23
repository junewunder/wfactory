#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use serde_json::Value;
use support::trial_case::{ARMS, Case, RUN, SPENDS_USAGE, files_in};
use support::{answers, succeeds};

#[test]
fn a_synthetic_case_with_no_gate_is_refused_before_any_repository_is_made() {
    for gate in ["", "gate = []", "gate = [\"\"]"] {
        let case = Case::synthetic(gate);
        case.refuses(
            case.runs(&[]),
            &["Greet the world (greet) is synthetic", "add gate,"],
        );
        assert_eq!(case.github.world.prompts(), []);
    }
}

#[test]
fn inside_a_unit_that_works_no_experiment_only_a_scripted_trial_runs() {
    let case = Case::new("development");
    let shown = case.github.unit();
    assert_eq!(shown["unit"]["kind"], "issue", "{shown:#}");
    let within = |unit: &str| {
        let mut command = case.runs(&[]);
        command.env("WF_UNIT", unit);
        command
    };
    let with_claude = |unit| {
        let mut command = within(unit);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        command
    };
    case.refuses(
        with_claude("1"),
        &["of the kind issue", "needs an experiment unit"],
    );
    let mut codex_may_take_it = within("1");
    codex_may_take_it.env("WFACTORY_CODEX_MODEL", "made-up-model");
    case.refuses(codex_may_take_it, &["needs an experiment unit"]);
    for no_unit in ["999", "one", ""] {
        case.refuses(with_claude(no_unit), &["WF_UNIT", "no such unit"]);
    }

    let output = succeeds(within("1"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!said.contains(SPENDS_USAGE), "{said}");
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["trial"]["worker"]["scripted"], true, "{shown:#}");
}

#[test]
fn a_model_trial_an_issue_units_session_detaches_with_job_start_is_refused() {
    let case = Case::new("development");
    let world = &case.github.world;
    assert_eq!(case.github.unit()["unit"]["kind"], "issue");
    world.installs(
        "claude",
        &format!("echo started >> '{}'", world.at("saw").display()),
    );
    let state = format!("WF_STATE_DIR={}", world.at("state").display());
    let start = ["--json", "job", "start", "--env", &state, "--"];
    let trial = [&[env!("CARGO_BIN_EXE_wfactory")], &RUN[..]].concat();
    let mut detaches = case.command(&[&start[..], &trial].concat());
    detaches
        .env("WF_UNIT", "1")
        .env_remove("WFACTORY_TRIAL_WORKER");
    let started = answers(detaches);
    let waited = case
        .command(&["--json", "job", "wait", &started["id"].to_string()])
        .output()
        .unwrap();
    let said = std::fs::read_to_string(started["output"].as_str().unwrap()).unwrap();
    assert!(!waited.status.success(), "{waited:?}: {said}");
    assert!(said.contains("needs an experiment unit"), "{said}");
    assert!(!case.worlds().exists(), "a repository was made: {said}");
    assert_eq!(world.saw(), Vec::<String>::new(), "a session started");
}

#[test]
fn an_unknown_case_or_arm_is_refused_with_the_known_ones_before_any_repository_is_made() {
    let case = Case::new("development");
    let asks = |id, arm| case.command(&["trial", "run", "--case", id, "--arm", arm]);
    case.refuses(
        asks("gret", "current"),
        &["\"gret\"", "Greet the world (greet)"],
    );
    case.refuses(
        asks("greet", "curent"),
        &["\"curent\"", "Its arms: current, minimal"],
    );
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["E-001", "does not have"],
    );
}

#[test]
fn a_held_out_case_opens_only_for_a_running_experiment_that_names_it_and_each_repeat_once() {
    let case = Case::new("held-out");
    case.refuses(
        case.runs(&[]),
        &["Greet the world (greet) is held out", "--experiment"],
    );
    case.plans_an_experiment("Made-up reminder");
    let in_it = ["--experiment", "E-001", "--repeat", "2"];
    case.refuses(case.runs(&in_it), &["Made-up reminder (E-001) is open"]);
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment("E-002", &[&["--case", "another"], &ARMS[..]].concat());
    case.refuses(
        case.runs(&["--experiment", "E-002"]),
        &[
            "Made-up nudge (E-002) does not name the case greet",
            "is held out",
        ],
    );
    let trial = case.records(&in_it);
    assert_eq!(trial["experiment"], "E-001");
    assert_eq!(trial["repeat"], 2);
    assert_eq!(trial["verdict"]["is"], "fail", "{trial:#}");

    let made = files_in(&case.worlds());
    let again = answers(case.runs(&in_it));
    assert_eq!(again["trial"], trial);
    assert_eq!(again["already_recorded"], true);
    assert_eq!(files_in(&case.worlds()), made);
    assert_eq!(
        files_in(&case.github.world.at("state/trials/E-001")),
        [PathBuf::from(again["path"].as_str().unwrap())]
    );
}

#[test]
fn a_held_out_case_is_refused_to_an_arm_its_experiment_does_not_name() {
    let case = Case::new("held-out");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment("E-002", &[&["--case", "greet"], &ARMS[..]].concat());
    let under = |experiment, arm| {
        case.command(&[
            "trial",
            "run",
            "--case",
            "greet",
            "--arm",
            arm,
            "--experiment",
            experiment,
        ])
    };
    case.refuses(
        under("E-001", "current"),
        &[
            "Made-up reminder (E-001) does not name the arm current",
            "it names no arms",
            "is held out",
        ],
    );
    case.refuses(
        under("E-002", "current+no-job-build"),
        &[
            "Made-up nudge (E-002) does not name the arm current+no-job-build",
            "its arms are current+no-job-clippy and current",
        ],
    );
}

#[test]
fn a_development_case_opens_in_an_experiment_that_does_not_name_the_arm() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    assert_eq!(
        case.records(&["--experiment", "E-001"])["experiment"],
        "E-001"
    );
}
