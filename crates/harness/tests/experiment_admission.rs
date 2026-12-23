#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::github::{GitHub, experiment_issue};
use support::succeeds;

const READY: &str = "wf-ready";
const EXPERIMENT: &str = "wf-experiment";

fn an_experiment_issue(labels: &[&str]) -> GitHub {
    let github = GitHub::with_issue(experiment_issue());
    github.shows_an_experiment_issue(labels);
    github
}

fn admits(github: &GitHub) {
    let ran = github.admits_experiments();
    assert!(ran.status.success(), "{ran:?}");
}

fn refuses(github: &GitHub) -> String {
    let ran = github.admits_experiments();
    assert!(!ran.status.success(), "{ran:?}");
    String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap()
}

fn the_unit(github: &GitHub) -> Value {
    let units = github.units();
    let [unit] = &units[..] else {
        panic!("{units:#?}");
    };
    unit.clone()
}

fn last_note(github: &GitHub) -> (String, String) {
    let shown = github.unit();
    let last = shown["transitions"].as_array().unwrap().last().unwrap();
    let text = |field: &str| last[field].as_str().unwrap().to_owned();
    (text("actor"), text("note"))
}

#[test]
fn an_approved_issue_gives_one_queued_unit_however_often_the_function_runs() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    for _ in 0..3 {
        admits(&github);
        let unit = the_unit(&github);
        assert_eq!(unit["state"], "queued");
        assert_eq!(unit["kind"], "experiment");
        assert_eq!(unit["key"], "experiment:E-001");
        assert_eq!(
            unit["payload"],
            json!({"experiment": "E-001", "issue": {"repo": "o/r", "number": 42}})
        );
    }
}

#[test]
fn an_issue_approved_as_code_work_gives_no_experiment() {
    let github = an_experiment_issue(&[READY]);
    admits(&github);
    assert_eq!(github.units(), [] as [Value; 0]);
}

#[test]
fn no_lane_takes_an_experiment_issue_as_code_work() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    succeeds(github.runs(&["schedule", "run", "issue-needs"]));
    github.works_the_issue();
    admits(&github);
    github.works_the_issue();
    let unit = the_unit(&github);
    assert_eq!(
        (&unit["kind"], &unit["state"], &unit["attempt"]),
        (&json!("experiment"), &json!("queued"), &json!(0)),
        "{unit:#}"
    );
    assert_eq!(github.steps(), [] as [&str; 0]);
}

#[test]
fn a_queued_unit_is_set_aside_when_its_approval_goes_and_queued_again_when_it_returns() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    let mut closed = experiment_issue();
    closed["state"] = json!("CLOSED");
    let mut renamed = experiment_issue();
    renamed["body"] = json!("The experiment is still to be written.");
    for (issue, labels, says) in [
        (
            experiment_issue(),
            &[][..],
            "it lost the label wf-experiment",
        ),
        (closed, &[EXPERIMENT], "it was closed"),
        (experiment_issue(), &[READY, EXPERIMENT], "Remove wf-ready"),
        (renamed, &[EXPERIMENT], "its body names no experiment"),
    ] {
        github.shows_an_experiment_issue(&[EXPERIMENT]);
        admits(&github);
        assert_eq!(the_unit(&github)["state"], "queued", "before: {says}");
        github.shows_the_issue(issue, labels);
        github.admits_experiments();
        assert_eq!(the_unit(&github)["state"], "parked", "{says}");
        let (actor, note) = last_note(&github);
        assert_eq!(actor, "factory");
        assert!(
            note.contains("github:o/r#42") && note.contains(says),
            "{note}"
        );
    }
}

#[test]
fn a_unit_the_owner_set_aside_or_dropped_stays_so() {
    for (verb, state) in [("park", "parked"), ("drop", "dropped")] {
        let github = an_experiment_issue(&[EXPERIMENT]);
        admits(&github);
        succeeds(github.runs(&["tracker", verb, "1", "--note", "not now"]));
        admits(&github);
        assert_eq!(the_unit(&github)["state"], state);
    }
}

#[test]
fn an_issue_with_both_labels_files_nothing_and_its_code_unit_ends_as_cannot() {
    let github = an_experiment_issue(&[READY, EXPERIMENT]);
    let refused = refuses(&github);
    assert!(
        refused.contains("github:o/r#42")
            && refused.contains("Remove wf-ready to have the experiment run"),
        "{refused}"
    );
    assert_eq!(github.units(), [] as [Value; 0]);
    github.works_the_issue();
    let unit = the_unit(&github);
    assert_eq!(
        (&unit["kind"], &unit["state"]),
        (&json!("issue"), &json!("stuck"))
    );
    let (_, note) = last_note(&github);
    assert!(
        note.starts_with("can't: ") && note.contains("Remove wf-experiment and requeue"),
        "{note}"
    );
    assert_eq!(github.steps(), ["claim"]);
}

#[test]
fn text_another_account_edited_last_approves_nothing() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    github.last_edited_by("stranger");
    let refused = refuses(&github);
    assert!(refused.contains("another account"), "{refused}");
    assert_eq!(github.units(), [] as [Value; 0]);
}

const MARKER: &str = "words-the-stranger-chose";

fn a_stranger_rewrites_the_line(github: &GitHub) {
    let mut rewritten = experiment_issue();
    rewritten["body"] = json!(format!("Experiment: {MARKER}"));
    github.shows_the_issue(rewritten, &[EXPERIMENT]);
    github.last_edited_by("stranger");
}

fn holds_back_the_strangers_words(said: &str) {
    assert!(said.contains("another account"), "{said}");
    assert!(!said.contains(MARKER), "{said}");
}

#[test]
fn a_line_another_account_wrote_is_refused_without_quoting_it() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    a_stranger_rewrites_the_line(&github);
    holds_back_the_strangers_words(&refuses(&github));
    assert_eq!(github.units(), [] as [Value; 0]);
}

#[test]
fn a_queued_unit_is_set_aside_without_quoting_the_account_that_rewrote_its_line() {
    let github = an_experiment_issue(&[EXPERIMENT]);
    admits(&github);
    a_stranger_rewrites_the_line(&github);
    holds_back_the_strangers_words(&refuses(&github));
    assert_eq!(the_unit(&github)["state"], "parked");
    holds_back_the_strangers_words(&last_note(&github).1);
    let shown = github.unit().to_string();
    assert!(!shown.contains(MARKER), "{shown}");
    github.shows_an_experiment_issue(&[EXPERIMENT]);
    github.last_edited_by("keeper");
    admits(&github);
    assert_eq!(the_unit(&github)["state"], "queued");
}

fn with_a_unit_already_for(payload: &Value) -> GitHub {
    let github = an_experiment_issue(&[EXPERIMENT]);
    let payload = payload.to_string();
    succeeds(github.runs(&[
        "tracker",
        "add",
        "Try it",
        "--kind",
        "experiment",
        "--payload",
        &payload,
    ]));
    succeeds(github.runs(&["tracker", "park", "1", "--note", "not now"]));
    github
}

#[test]
fn a_second_issue_for_an_experiment_is_told_which_one_asked_first() {
    let github = with_a_unit_already_for(
        &json!({"experiment": "E-001", "issue": {"repo": "o/r", "number": 41}}),
    );
    let refused = refuses(&github);
    for part in ["github:o/r#42", "github:o/r#41", "tracker drop 1"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert_eq!(the_unit(&github)["state"], "parked");
}

#[test]
fn an_experiment_queued_by_hand_is_not_filed_a_second_time_while_it_is_open() {
    let github = with_a_unit_already_for(&json!({"experiment": "E-001"}));
    admits(&github);
    assert_eq!(the_unit(&github)["state"], "parked");
}
