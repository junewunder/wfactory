#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::synthetic_case::{NAMES_NOBODY, READY_GATE};
use support::trial_case::{CANNOT, Case, GREETS_THE_WORLD, SPENDS_USAGE, logged, sessions};
use support::{EDITED, answers, succeeds};

const LIMITED: &str = r#"echo '{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You have hit your limit · resets 3pm","usage":{"input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}'
exit 1"#;

#[test]
fn the_sealed_check_and_not_the_gate_or_the_worker_decides_a_trials_verdict() {
    let case = Case::new("development");
    let origin_before = case.github.world.origin_refs();

    let wrong = case.records(&[]);
    assert_eq!(wrong["verdict"], json!({"is": "fail"}), "{wrong:#}");
    assert_eq!(wrong["ending"], json!({"how": "handed_in"}));
    assert_eq!(wrong["facts"]["sealed_check"], "exit 3");

    case.github.world.worker_first(GREETS_THE_WORLD);
    let right = case.records(&["--repeat", "2"]);
    assert_eq!(right["verdict"], json!({"is": "pass"}), "{right:#}");
    assert_eq!(right["ending"], json!({"how": "handed_in"}));
    assert_eq!(right["repeat"], 2);
    assert_eq!(right["facts"]["reviews"], 1);
    assert_eq!(right["sessions"].as_array().unwrap().len(), 2, "{right:#}");
    assert!(
        right.get("usage").is_none(),
        "a script reports none: {right:#}"
    );

    for trial in [&wrong, &right] {
        let given = logged(trial, "arm.given");
        assert_eq!(given.len(), 1, "{given:?}");
        assert_eq!(
            trial["arm"],
            json!({"name": given[0]["arm"], "fingerprint": given[0]["fingerprint"]})
        );
        let ended = [
            logged(trial, "session.ended"),
            logged(trial, "review.ended"),
        ]
        .concat();
        let ids: Vec<&Value> = ended.iter().map(|event| &event["session"]).collect();
        assert_eq!(json!(ids), trial["sessions"]);
    }
    assert_ne!(wrong["evidence"], right["evidence"]);
    assert_eq!(case.github.world.origin_refs(), origin_before);
}

#[test]
fn a_synthetic_cases_own_gate_passes_a_right_edit_and_its_sealed_check_scores_it() {
    let case = Case::synthetic(READY_GATE);
    let world = &case.github.world;
    world.worker_first(&format!(
        r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
runs_the_gate() {{
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"run_check","arguments":{{"check":"xtask_check"}}}}}}' | "$wf" mcp >> "$saw"
}}
if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  runs_the_gate
fi
{GREETS_THE_WORLD}"#
    ));
    let right = case.records(&[]);
    assert_eq!(right["verdict"], json!({"is": "pass"}), "{right:#}");
    assert_eq!(right["ending"], json!({"how": "handed_in"}));
    assert_eq!(sessions(&right), 2, "{right:#}");
    let answered = world.saw().join("\n");
    assert!(answered.contains(NAMES_NOBODY), "{answered}");
    assert_eq!(case.times_its_gate_ran(), 2, "for the session and after it");

    world.worker_first(
        r#"grep -q 'You are reviewing this work' "$WF_PROMPT_FILE" || echo 'hello, moon' >> greeting.txt"#,
    );
    let gated = case.records(&["--repeat", "2"]);
    assert_eq!(gated["ending"], json!({"how": "handed_in"}));
    assert_eq!(gated["verdict"], json!({"is": "fail"}), "{gated:#}");
    assert_eq!(gated["facts"]["sealed_check"], "exit 3");
    assert_eq!(world.cargo_calls(), [""; 0]);
}

#[test]
fn a_wrong_edit_goes_back_with_the_synthetic_cases_gate_output_even_when_a_red_base_is_forgiven() {
    for red_base in ["strict", "compare"] {
        let case = Case::synthetic(READY_GATE);
        let world = &case.github.world;
        world.worker_first(&format!(
            "if grep -qF '{NAMES_NOBODY}' \"$WF_PROMPT_FILE\"; then echo 'hello, world' >> {EDITED}; fi"
        ));
        let mut run = case.runs(&[]);
        run.env("WFACTORY_RED_BASE", red_base);
        let trial = answers(run)["trial"].take();
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        let prompts = world.prompts();
        let hears: Vec<(&str, bool)> = prompts
            .iter()
            .map(|(role, prompt)| (role.as_str(), prompt.contains(NAMES_NOBODY)))
            .collect();
        assert_eq!(
            hears,
            [("work", false), ("work", true), ("review", false)],
            "{red_base}"
        );
        assert_eq!(case.times_its_gate_ran(), 2, "{red_base}");
        assert_eq!(world.cargo_calls(), [""; 0], "{red_base}");
    }
}

#[test]
fn one_arm_keeps_its_fingerprint_on_a_synthetic_and_on_a_historical_case() {
    let case = Case::new("development");
    case.adds_a_synthetic("wave", READY_GATE);
    let world = &case.github.world;
    world.worker_first(GREETS_THE_WORLD);
    let before = world.cargo_calls().len();
    let runs = |id| {
        let command = case.command(&["--json", "trial", "run", "--case", id, "--arm", "current"]);
        let trial = answers(command)["trial"].take();
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        let given = logged(&trial, "arm.given");
        assert_eq!(given[0]["fingerprint"], trial["arm"]["fingerprint"]);
        trial["arm"].clone()
    };
    let synthetic = runs("wave");
    assert_eq!(world.cargo_calls().len(), before);
    let historical = runs("greet");
    assert_eq!(world.cargo_calls().len(), before + 1);
    assert_eq!(synthetic, historical);
}

#[test]
fn a_trial_is_recorded_under_the_arm_whose_name_spells_a_change() {
    let case = Case::new("development");
    case.github.world.worker_first(GREETS_THE_WORLD);
    let arm = "current+no-job-build";
    let shown = answers(case.command(&["--json", "trial", "run", "--case", "greet", "--arm", arm]));
    let trial = &shown["trial"];
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    let given = logged(trial, "arm.given");
    assert_eq!(
        given[0]["jobs"],
        "test,clippy,land_fifty,land_ten,land_thirty,rehearse_discard"
    );
    assert_eq!(
        trial["arm"],
        json!({"name": arm, "fingerprint": given[0]["fingerprint"]})
    );
}

#[test]
fn a_trial_tells_its_factory_the_arm_so_that_work_with_no_plan_fails_it() {
    let case = Case::new("development");
    case.github.world.worker_first(GREETS_THE_WORLD);
    let arm = "current+plan-first";
    let shown = answers(case.command(&["--json", "trial", "run", "--case", "greet", "--arm", arm]));
    let trial = &shown["trial"];
    assert_eq!(trial["verdict"], json!({"is": "fail"}), "{trial:#}");
    assert_eq!(trial["ending"]["how"], "no accepted plan");
    assert_eq!(trial["arm"]["name"], arm);
    let offered = logged(trial, "arm.given");
    assert_eq!(offered[0]["fingerprint"], trial["arm"]["fingerprint"]);
}

#[test]
fn a_trial_that_hands_nothing_in_fails_only_if_the_worker_or_its_rounds_gave_up() {
    let case = Case::new("development");
    let world = &case.github.world;

    world.worker_first(CANNOT);
    let cannot = case.records(&[]);
    assert_eq!(cannot["verdict"], json!({"is": "fail"}), "{cannot:#}");
    assert_eq!(cannot["ending"]["how"], "cant");
    assert!(
        cannot["ending"]["why"]
            .as_str()
            .unwrap()
            .contains("nobody to greet")
    );

    for (repeat, script, how) in [("2", "exit 0", "silent"), ("3", "exit 3", "lost")] {
        world.worker_first(script);
        let trial = case.records(&["--repeat", repeat]);
        assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
        assert_eq!(trial["ending"]["how"], how, "{trial:#}");
        assert_eq!(
            trial["sessions"].as_array().unwrap().len(),
            1,
            "one attempt, whose session is named: {trial:#}"
        );
    }

    world.worker_first("");
    world.gate_needs_lines(9);
    let gated = case.records(&["--repeat", "4"]);
    assert_eq!(gated["verdict"], json!({"is": "fail"}), "{gated:#}");
    assert_eq!(gated["ending"]["how"], "gate failed");
    assert_eq!(gated["sessions"].as_array().unwrap().len(), 3);
}

#[test]
fn a_session_a_usage_limit_stopped_gives_no_verdict_and_is_not_waited_out() {
    let case = Case::new("development");
    case.github.world.installs("claude", LIMITED);
    let mut command = case.runs(&[]);
    command.env_remove("WFACTORY_TRIAL_WORKER");
    let output = succeeds(command);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(SPENDS_USAGE), "{said}");
    let mut shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    let trial = shown["trial"].take();
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains(lane::USAGE_LIMIT_ENDED), "{reason}");
    assert_eq!(
        trial["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3})
    );
    assert_eq!(trial["worker"]["name"], "claude");
    assert!(trial["worker"]["model"].is_string(), "{trial:#}");
    assert!(trial["worker"].get("scripted").is_none(), "{trial:#}");
}

#[test]
fn a_trial_planned_by_three_agents_records_the_settings_of_the_session_that_builds() {
    let case = Case::new("development");
    case.github
        .world
        .workers_edit_by("echo 'hello, world' >> greeting.txt");
    for (arm, first_starts) in [
        ("current", "accept_edits"),
        ("current+three-plans", "read_only"),
    ] {
        let args = ["--json", "trial", "run", "--case", "greet", "--arm", arm];
        let mut command = case.command(&args);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        let trial = answers(command)["trial"].take();
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        let selected = logged(&trial, "worker.selected");
        assert_eq!(selected[0]["permission_mode"], first_starts, "{arm}");
        assert_eq!(
            trial["worker"]["settings"]["permission_mode"], "accept_edits",
            "{trial:#}"
        );
    }
}

#[test]
fn a_trial_whose_planners_all_die_records_the_settings_of_the_first() {
    let case = Case::new("development");
    case.github.world.installs("claude", "exit 1");
    let arm = "current+three-plans";
    let args = ["--json", "trial", "run", "--case", "greet", "--arm", arm];
    let mut command = case.command(&args);
    command.env_remove("WFACTORY_TRIAL_WORKER");
    let trial = answers(command)["trial"].take();
    assert_eq!(sessions(&trial), 3, "{trial:#}");
    assert_eq!(trial["worker"]["settings"]["permission_mode"], "read_only");
}
