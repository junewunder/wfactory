#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::answers;
use support::trial_case::{ARMS, Case};

const TWO_CHANGES: &str = "current+no-job-build+no-rule-machine-first";

#[test]
fn an_experiment_whose_arms_differ_in_one_offered_job_runs() {
    let case = Case::new("development");
    case.compares("current", "current+no-job-build", false);
    let trial = case.records(&["--experiment", "E-001"]);
    assert_eq!(trial["facts"]["arms_differ_in"], json!(["job build"]));
    let outside = case.records(&[]);
    assert!(
        outside["facts"].get("arms_differ_in").is_none(),
        "{outside:#}"
    );
}

#[test]
fn arms_that_differ_in_a_job_and_the_ground_rules_run_only_when_compared_whole() {
    let refused = Case::new("development");
    refused.compares("current", TWO_CHANGES, false);
    refused.refuses(
        refused.runs(&["--experiment", "E-001"]),
        &[
            "Made-up reminder (E-001) names the arms current and",
            "differ in 2 parts",
            "job build, ground rules",
            "compare_whole_arms = true",
            "experiment reopen E-001",
        ],
    );

    let whole = Case::new("development");
    whole.compares("current", TWO_CHANGES, true);
    let trial = whole.records(&["--experiment", "E-001"]);
    assert_eq!(
        trial["facts"]["arms_differ_in"],
        json!(["job build", "ground rules"])
    );
}

#[test]
fn arms_with_two_names_and_the_same_content_are_refused_before_a_repository_is_made() {
    let spelled_out = "current+no-first-inputs+no-job-build+no-job-clippy+no-job-land_fifty+no-job-land_ten+no-job-land_thirty+no-job-rehearse_discard+no-job-test+no-rule-build-and-clippy-as-jobs+no-rule-check-at-every-commit+no-rule-format-before-the-gate+no-rule-job-by-id+no-rule-machine-first+no-rule-test-file-as-a-job+no-rule-wf-waits-for-room+no-rule-whole-suite-never-in-the-shell";
    let case = Case::new("development");
    case.compares("minimal+no-first-inputs", spelled_out, false);
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["Made-up reminder (E-001)", "the same under two names"],
    );
}

#[test]
fn an_arm_this_build_lacks_is_let_through_only_when_compared_whole() {
    let case = Case::new("development");
    case.compares("current", "unheard-of@0123456789ab", false);
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["cannot be told", "no arm \"unheard-of\""],
    );

    let whole = Case::new("development");
    whole.compares("current", "unheard-of@0123456789ab", true);
    let trial = whole.records(&["--experiment", "E-001"]);
    assert_eq!(
        trial["facts"].get("arms_differ_in"),
        Some(&Value::Null),
        "{trial:#}"
    );
}

#[test]
fn an_arm_edited_after_its_first_recorded_trial_is_refused_before_a_repository_is_made() {
    let case = Case::new("held-out");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    let in_it = ["--experiment", "E-001"];
    let mut first = answers(case.runs(&in_it));
    let path = PathBuf::from(first["path"].as_str().unwrap());
    let now = first["trial"]["arm"]["fingerprint"].take();
    let before_the_edit = "print-before-the-edit";
    first["trial"]["arm"]["fingerprint"] = json!(before_the_edit);
    std::fs::write(&path, first["trial"].to_string()).unwrap();
    std::fs::remove_dir_all(case.worlds()).unwrap();

    let refuses_a_second = || {
        case.refuses(
            case.runs(&["--experiment", "E-001", "--repeat", "2"]),
            &[
                "Made-up reminder (E-001)",
                before_the_edit,
                now.as_str().unwrap(),
                "experiment new with --extends E-001",
                "held-out cases",
            ],
        );
    };
    refuses_a_second();

    first["trial"]["arm"]["fingerprint"] = now.clone();
    let slipped_in = path.with_file_name("ffffffff-slipped-in.json");
    std::fs::write(slipped_in, first["trial"].to_string()).unwrap();
    refuses_a_second();
}

#[test]
fn an_arm_that_gives_a_guide_on_edit_works_only_a_case_whose_base_gives_it() {
    let under_it = |case: &Case| {
        let arm = "current+edit-machine-first";
        let run = ["--json", "trial", "run", "--case", "greet", "--arm", arm];
        answers(case.command(&run))["trial"].take()
    };
    let older = Case::new("development");
    let asked_before = older.github.world.prompts().len();
    let trial = under_it(&older);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("base has no guides/machine-first.md"),
        "{reason}"
    );
    assert_eq!(trial["sessions"], json!([]));
    assert_eq!(older.github.world.prompts().len(), asked_before);

    let gives_it = Case::whose_base_holds(
        "development",
        &[
            (
                "guides/machine-first.md",
                include_str!("../../../guides/machine-first.md"),
            ),
            (
                ".claude/settings.json",
                include_str!("../../../.claude/settings.json"),
            ),
            ("crates/harness/hook.sh", include_str!("../hook.sh")),
        ],
    );
    let trial = under_it(&gives_it);
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
}
