#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::EDITED;
use support::github::{GitHub, tools_in};

const TITLE: &str = "`greet --all`: greet: no names";

fn defect() -> Value {
    json!({
        "observed": {"command": "greet --all", "output": "greet: no names"},
        "reproduce": {"command": "greet --all"},
        "expected": "It greets everyone."
    })
}

fn lists_its_tools() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
}

fn reports(id: u32, defect: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "report_defect", "arguments": defect}})
}

fn works_its_issue_to_a_pull_request(github: &GitHub) {
    github.works_the_issue();
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "review", "status", "pull request"],
        "{:#?}",
        github.unit()
    );
}

#[test]
fn a_session_files_the_defect_it_met_and_goes_on_with_its_own_issue() {
    let github = GitHub::with_a_ready_issue();
    let mut blank = defect();
    blank["expected"] = json!("");
    github.sessions_ask_their_server(
        &[lists_its_tools(), reports(2, &blank), reports(3, &defect())],
        &format!("echo hello > {EDITED}"),
    );
    works_its_issue_to_a_pull_request(&github);

    let answers = github.answers_of_their_server();
    let [listed, refused, filed] = &answers[..] else {
        panic!("{answers:#?}");
    };
    let tools = tools_in(listed);
    assert!(
        tools.iter().any(|tool| tool == "report_defect"),
        "{tools:?}"
    );
    let [refused, filed] = [refused, filed].map(|answer| &answer["result"]);
    assert_eq!(refused["isError"], true, "{refused:#}");
    assert!(refused.to_string().contains("`expected`"), "{refused:#}");
    assert_eq!(filed["isError"], false, "{filed:#}");
    assert_eq!(filed["content"][0]["text"], format!("{TITLE} (#100)"));
    let issues = github.pieces("issues");
    let [issue] = issues.as_array().unwrap().as_slice() else {
        panic!("{issues:#}");
    };
    assert_eq!(issue["title"], TITLE);
    assert_eq!(
        issue["labels"],
        json!([{"name": "bug"}]),
        "Only the owner admits work, so a report puts no wf-ready or wf-experiment on its issue"
    );
    assert_eq!(github.writes_to_issues().len(), 1);
}

#[test]
fn a_review_is_not_offered_the_tool_and_a_report_from_one_makes_no_call() {
    let github = GitHub::with_a_ready_issue();
    github.reviews_ask_their_server(&[lists_its_tools(), reports(2, &defect())]);
    works_its_issue_to_a_pull_request(&github);

    let answers = github.answers_of_the_reviews_server();
    let [listed, called] = &answers[..] else {
        panic!("{answers:#?}");
    };
    let tools = tools_in(listed);
    assert!(tools.iter().any(|tool| tool == "submit"), "{tools:?}");
    assert!(
        !tools.iter().any(|tool| tool == "report_defect"),
        "{tools:?}"
    );
    assert!(called["error"].is_object(), "{called:#}");
    let calls = github.pieces("calls");
    let looks_at_the_queue = |call: &Value| {
        call[1].as_str().is_some_and(|path| {
            path.starts_with("repos/o/r/issues?") && path.contains("sort=updated")
        })
    };
    assert!(
        calls
            .as_array()
            .is_none_or(|calls| calls.iter().all(looks_at_the_queue)),
        "{calls:#}"
    );
    assert_eq!(github.writes_to_issues(), Vec::<String>::new());
}
