#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::github::GitHub;
use support::succeeds;
use wf::json;

const PROPOSE: [&str; 3] = ["propose", "--from", "draft.json"];

#[test]
fn the_command_files_a_draft_labelled_proposed_and_refuses_its_source_a_second_time() {
    let github = GitHub::with_a_ready_issue();
    let draft = json!({"title": "Sweep the hall", "body": "Dust.", "source_key": "dust"});
    std::fs::write(github.world.repo().join("draft.json"), draft.to_string()).unwrap();
    let filed = String::from_utf8(succeeds(github.runs(&PROPOSE)).stdout).unwrap();
    assert_eq!(filed, "proposed https://github.test/o/r/issues/100\n");

    let refused = github.runs(&PROPOSE).output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(
        why.contains("issue #100 (open) already carries the source key dust"),
        "{why}"
    );
    let issues = github.issues_filed_by_command();
    let [issue] = &issues[..] else {
        panic!("{issues:#?}");
    };
    assert_eq!(issue["title"], "Sweep the hall");
    assert_eq!(issue["labels"], json!([{"name": "proposed"}]));
}
