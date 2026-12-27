#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::github::GitHub;

const FIRST: &str = "The greeting is too quiet.";
const LATER: &str = "The greeting is in one language only.";
const UNMET: &str = "The reader is not greeted by name, as Done when asks.";

fn reviewed_twice(kind: &str, finding: &str) -> GitHub {
    let github = GitHub::with_a_ready_issue();
    github.world.next_review_finds(FIRST);
    github.world.the_review_after_it_finds(kind, finding);
    github.works_the_issue();
    github
}

#[test]
fn a_second_review_with_only_further_findings_lands_the_unit_and_one_issue_holds_them() {
    let home = std::env::home_dir().unwrap();
    let said = format!("{LATER} See {}/notes.", home.display());
    let github = reviewed_twice("further", &said);
    github.lands_what_is_finished();
    let reviews = github
        .steps()
        .iter()
        .filter(|step| **step == "review")
        .count();
    assert_eq!(reviews, 2, "{:#?}", github.steps());
    assert_eq!(
        github.unit()["unit"]["state"],
        "done",
        "{:#}",
        github.unit()
    );
    assert!(github.greeting_on_main().is_some());

    let issues = github.pieces("issues");
    let [issue] = issues.as_array().unwrap().as_slice() else {
        panic!("{issues:#}");
    };
    assert_eq!(issue["labels"], json!([]));
    let body = issue["body"].as_str().unwrap();
    assert!(
        body.contains(LATER) && body.contains("~/notes") && !body.contains(FIRST),
        "{body}"
    );
    assert_eq!(
        github.pieces("links"),
        json!({"issues/42/sub_issues": [9100]})
    );
    let merged = support::logged(&github.world.at("state"), "pull_request.merged");
    assert_eq!(merged[0]["further_findings"], 1, "{merged:#?}");
}

fn goes_back_to_the_session(kind: &str, finding: &str) {
    let github = reviewed_twice(kind, finding);
    let steps = github.steps();
    let reviews = steps.iter().filter(|step| **step == "review").count();
    assert_eq!(reviews, 3, "{steps:#?}");
    let prompts = github.world.prompts();
    let (_, last_session) = prompts.iter().rfind(|(role, _)| role == "work").unwrap();
    assert!(last_session.contains(finding), "{last_session}");
    assert_eq!(github.pieces("issues"), Value::Null);
}

#[test]
fn a_second_review_that_names_an_unmet_request_goes_back_to_the_session() {
    goes_back_to_the_session("asked_for", UNMET);
}

#[test]
fn a_first_finding_still_open_in_the_second_review_goes_back_though_it_is_called_further() {
    goes_back_to_the_session("further", FIRST);
}

#[test]
fn a_reader_keeps_further_findings_locally_and_the_passing_review_opens_the_pull_request() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    std::fs::write(world.at("gh/viewer-permission"), "READ").unwrap();
    world.next_review_finds(FIRST);
    world.the_review_after_it_finds("further", LATER);
    github.works_the_issue();
    assert_eq!(
        github.steps().last(),
        Some(&"pull request"),
        "{:#}",
        github.unit()
    );
    assert!(github.writes_to_issues().is_empty());
    let state = world.at("state");
    assert!(support::logged(&state, "review.further_filed").is_empty());
    let kept = support::logged(&state, "issue.kept_local");
    let path = kept[0]["path"].as_str().unwrap();
    let draft: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(draft["body"].as_str().unwrap().contains(LATER), "{draft}");
    let gathered = std::fs::read_to_string(
        lane::gathered_dir(&github.work_tree()).join("further-findings.md"),
    )
    .unwrap();
    assert!(
        gathered.contains("nothing written") && gathered.contains(path),
        "{gathered}"
    );
}
