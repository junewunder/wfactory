#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::answers;
use support::synthetic_case::READY_GATE;
use support::trial_case::{Case, logged};

const RUNS_CHOSEN_TESTS: (&str, &str) = ("xtask/src/main.rs", "const QUICK: &str = \"quick\";\n");
const TAKES_SEVERAL: (&str, &str) = ("xtask/src/test_run/targets.rs", "pub struct Targets;\n");
const RUNS_THE_FIVE: &str = r#"echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_check","arguments":{"check":"tests_beside_wf_and_lane"}}}' | "$wf" mcp >&2"#;
const CHOOSES: &str = "current+chosen-tests";
const WHOLE: &str = "current+whole-check";
const EVERY_LANE: [(&str, &str); 1] = [("WFACTORY_CHOSEN_TESTS", "all")];

fn case_from(files: &[(&str, &str)], chooses: bool) -> Case {
    case_whose_session(files, chooses, ":")
}

fn case_whose_session(files: &[(&str, &str)], chooses: bool, then: &str) -> Case {
    let case = Case::whose_base_holds("development", files);
    let world = &case.github.world;
    let package = |name: &str, tests: &[&str]| {
        let targets: Vec<Value> = tests
            .iter()
            .map(|test| json!({"kind": ["test"], "name": test, "test": true, "src_path": format!("/w/tests/{test}.rs")}))
            .collect();
        json!({"name": name, "targets": targets})
    };
    let metadata = json!({
        "workspace_root": "/w",
        "packages": [
            package("greets", &["loud"]),
            package("toy", &["up"]),
            package("tool-factory", &["take", "owner"]),
            package("wfactory", &["follow_ups"]),
            package("test-factory", &["own_runner"]),
        ],
    });
    std::fs::write(world.at("metadata"), metadata.to_string()).unwrap();
    world.gate_first(&format!(
        r#"if [ "$1" = metadata ]; then exec cat '{metadata}'; fi
echo "cargo $*" >> '{calls}'
case "$*" in
  *'xtask check')
    echo 'xtask check: cargo clippy'
    echo 'xtask check: tests'
    sleep 1
    echo 'every test ran' >> '{calls}' ;;
esac
exit 0"#,
        metadata = world.at("metadata").display(),
        calls = world.at("calls").display(),
    ));
    let choice = if chooses {
        r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
  echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"choose_tests","arguments":{"targets":["-p greets --test loud"],"why":"it covers the greeting"}}}' | "$wf" mcp >&2"#
    } else {
        ":"
    };
    world.worker_first(&format!(
        r#"if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  echo 'hello, world' >> greeting.txt
  {choice}
  {then}
fi"#
    ));
    std::fs::remove_file(world.at("calls")).unwrap();
    case
}

fn runs(case: &Case, arm: &str, more: &[&str], env: &[(&str, &str)]) -> Value {
    let args = [
        &["--json", "trial", "run", "--case", "greet", "--arm", arm],
        more,
    ]
    .concat();
    let mut command = case.command(&args);
    command.envs(env.iter().copied());
    answers(command)["trial"].clone()
}

fn checks(case: &Case) -> Vec<String> {
    let calls = case.github.world.calls().into_iter();
    calls
        .filter(|call| call.contains("xtask") || call.contains("test"))
        .collect()
}

fn rule(trial: &Value) -> [&Value; 3] {
    [
        &trial["verdict"]["is"],
        &trial["facts"]["checked_by"],
        &trial["ending"]["how"],
    ]
}

#[test]
fn with_the_setting_on_a_trial_is_handed_over_after_the_tests_its_session_chose() {
    let case = case_from(&[RUNS_CHOSEN_TESTS], true);
    let trial = runs(&case, "current", &[], &EVERY_LANE);
    assert_eq!(
        rule(&trial),
        ["pass", "chosen_tests", "handed_in"],
        "{trial:#}"
    );
    assert_eq!(
        checks(&case),
        [
            "cargo xtask quick",
            "cargo xtask test -p greets --test loud"
        ]
    );
    assert_eq!(trial["arm"]["name"], "current");
    let named = &logged(&trial, "arm.given")[0];
    assert_eq!(named["checked_by"], "chosen_tests", "{named:#}");
    assert_eq!(
        named["checks"], "xtask_check_but_tests,tests_beside_wf_and_lane",
        "{named:#}"
    );
    assert_eq!(named["fingerprint"], trial["arm"]["fingerprint"]);
}

#[test]
fn a_trial_is_offered_the_five_together_only_on_a_base_whose_xtask_takes_several_targets() {
    for (base, is_offered) in [
        (&[RUNS_CHOSEN_TESTS, TAKES_SEVERAL][..], true),
        (&[RUNS_CHOSEN_TESTS], false),
    ] {
        let case = case_whose_session(base, true, RUNS_THE_FIVE);
        let trial = runs(&case, "current", &[], &EVERY_LANE);
        assert_eq!(
            rule(&trial),
            ["pass", "chosen_tests", "handed_in"],
            "{trial:#}"
        );
        let checks = checks(&case);
        assert_eq!(
            checks
                .iter()
                .any(|check| check.contains("-p toy --test up")),
            is_offered,
            "{checks:?}"
        );
    }
}

#[test]
fn a_base_older_than_chosen_tests_runs_the_same_lints_clippy_and_tests_and_no_other() {
    let case = case_from(&[], true);
    let trial = runs(&case, "current", &[], &EVERY_LANE);
    assert_eq!(
        rule(&trial),
        ["pass", "chosen_tests", "handed_in"],
        "{trial:#}"
    );
    assert_eq!(
        checks(&case),
        [
            "cargo xtask check",
            "cargo test --locked -p greets --test loud"
        ]
    );
}

#[test]
fn two_arms_of_an_experiment_may_differ_in_their_rule_alone_whatever_the_setting() {
    let case = case_from(&[RUNS_CHOSEN_TESTS], true);
    case.compares(WHOLE, CHOOSES, false);
    std::fs::write(case.github.world.at("calls"), "").unwrap();
    for (arm, by, env, runs_every_test) in [
        (WHOLE, "whole_check", &EVERY_LANE[..], true),
        (CHOOSES, "chosen_tests", &[], false),
    ] {
        let before = checks(&case).len();
        let trial = runs(&case, arm, &["--experiment", "E-001"], env);
        assert_eq!(rule(&trial), ["pass", by, "handed_in"], "{trial:#}");
        assert_eq!(
            trial["facts"]["arms_differ_in"],
            json!(["checks it is handed over after"])
        );
        assert_eq!(
            checks(&case)[before..]
                .iter()
                .any(|call| call == "every test ran"),
            runs_every_test
        );
    }
}

#[test]
fn a_session_that_never_says_which_tests_it_needs_fails_its_trial() {
    let case = case_from(&[RUNS_CHOSEN_TESTS], false);
    let trial = runs(&case, CHOOSES, &[], &[]);
    assert_eq!(
        rule(&trial),
        ["fail", "chosen_tests", "no tests chosen"],
        "{trial:#}"
    );
    assert_eq!(checks(&case), [""; 0]);
}

#[test]
fn a_synthetic_cases_own_gate_stands_for_the_lints_and_clippy() {
    let case = Case::synthetic(READY_GATE);
    case.github.world.worker_first(
        r#"if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  echo 'hello, world' >> greeting.txt
  wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
  echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"choose_tests","arguments":{"targets":[],"why":"the gate runs its test"}}}' | "$wf" mcp >&2
fi"#,
    );
    let trial = runs(&case, CHOOSES, &[], &[]);
    assert_eq!(trial["facts"]["checked_by"], "chosen_tests", "{trial:#}");
    assert!(case.times_its_gate_ran() > 0);
}
