#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::github::{GitHub, tools_in};
use support::{EDITED, succeeds};

const DEFECT_REPORTS: &str = "WFACTORY_REHEARSE_DEFECT_REPORTS";
const TITLE: &str = "`greet --all`: greet: no names";

fn a_session_reports_and_finishes_its_issue(switched_on: bool) -> (GitHub, Vec<Value>) {
    let github = GitHub::with_a_ready_issue();
    let defect = json!({
        "observed": {"command": "greet --all", "output": "greet: no names"},
        "reproduce": {"command": "greet --all"},
        "expected": "It greets everyone."
    });
    let mut blank = defect.clone();
    blank["expected"] = json!("");
    let reports = |id: u32, defect: &Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "report_defect", "arguments": defect}});
    github.sessions_ask_their_server(
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            reports(2, &blank),
            reports(3, &defect),
        ],
        &format!("echo hello > {EDITED}"),
    );
    let mut lane = github.runs(&["lane", "--name", "t", "--once"]);
    if switched_on {
        lane.env(DEFECT_REPORTS, "on");
    }
    succeeds(lane);
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "review", "status", "pull request"],
        "{:#?}",
        github.unit()
    );
    let answers = github.answers_of_their_server();
    assert_eq!(answers.len(), 3, "{answers:#?}");
    (github, answers)
}

#[test]
fn a_session_files_the_defect_it_met_and_goes_on_with_its_own_issue() {
    let (github, answers) = a_session_reports_and_finishes_its_issue(true);
    let tools = tools_in(&answers[0]);
    assert!(
        tools.iter().any(|tool| tool == "report_defect"),
        "{tools:?}"
    );
    let [refused, filed] = [&answers[1]["result"], &answers[2]["result"]];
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
        json!([{"name": "proposed"}, {"name": "bug"}])
    );
    assert_eq!(github.writes_to_issues().len(), 1);
}

#[test]
fn switched_off_no_session_is_offered_the_tool_and_a_report_makes_no_call() {
    let (github, answers) = a_session_reports_and_finishes_its_issue(false);
    let tools = tools_in(&answers[0]);
    assert!(tools.iter().any(|tool| tool == "tell_owner"), "{tools:?}");
    assert!(
        !tools.iter().any(|tool| tool == "report_defect"),
        "{tools:?}"
    );
    for called in &answers[1..] {
        assert!(called["error"].is_object(), "{called:#}");
    }
    assert_eq!(github.pieces("calls"), Value::Null);
    assert_eq!(github.writes_to_issues(), Vec::<String>::new());
}
