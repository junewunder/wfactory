#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::github::GitHub;
use support::succeeds;
use wf::json;

const PROPOSE: [&str; 3] = ["propose", "--from", "draft.json"];

#[test]
fn the_command_files_a_draft_with_no_label_and_refuses_its_source_a_second_time() {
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
    assert_eq!(issue["labels"], json!([]));
}

#[test]
fn only_a_terminal_command_can_file_the_kept_draft_as_a_reader() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    std::fs::write(world.at("gh/viewer-permission"), "READ").unwrap();
    let draft = json!({"title": "Sweep the hall", "body": "Dust.", "source_key": "dust"});
    std::fs::write(world.repo().join("draft.json"), draft.to_string()).unwrap();
    let refused = github.runs(&PROPOSE).output().unwrap();
    assert!(
        !refused.status.success(),
        "Require a terminal for the reader exception"
    );
    assert!(github.writes_to_issues().is_empty());
    let events = support::logged(&world.at("state"), "issue.kept_local");
    let logged = json!(events).to_string();
    for field in ["title", "body", "source_key"] {
        assert!(
            !logged.contains(draft[field].as_str().unwrap()),
            "Keep the draft's {field} in the file and log only its location and the permission decision"
        );
    }
    let kept = events[0]["path"].as_str().unwrap();
    assert!(std::path::Path::new(kept).starts_with(world.at("state/drafts")));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains(kept),
        "{refused:?}"
    );

    let filed = in_terminal(&github, kept);
    assert!(filed.status.success(), "{filed:?}");
    assert!(
        String::from_utf8_lossy(&filed.stderr).contains("o/r as @keeper"),
        "Name the account that filed the draft: {filed:?}"
    );
    let issues = github.issues_filed_by_command();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["title"], draft["title"]);
    assert!(issues[0]["body"].as_str().unwrap().starts_with("Dust."));
}

fn in_terminal(github: &GitHub, kept: &str) -> std::process::Output {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let screen = std::fs::File::options()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    github
        .runs(&["propose", "--from", kept])
        .stdin(screen.try_clone().unwrap())
        .stdout(screen)
        .output()
        .unwrap()
}

#[test]
fn a_reader_can_file_the_sessions_defect_once_even_after_todays_proposal() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    std::fs::write(world.at("gh/viewer-permission"), "READ").unwrap();
    let report = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "report_defect", "arguments": {
            "observed": {"command": "greet --all", "output": "greet: no names"},
            "reproduce": {"command": "greet --all"},
            "expected": "It greets everyone."
        }}
    });
    github.sessions_ask_their_server(&[report], &format!("echo hello > {}", support::EDITED));
    github.works_the_issue();
    assert!(github.writes_to_issues().is_empty());
    let answer = &github.answers_of_their_server()[0]["result"];
    assert_eq!(answer["isError"], true, "{answer}");
    let why = answer["content"][0]["text"].as_str().unwrap();
    let kept = why.split_once("Draft kept at ").unwrap().1;
    let proposal = json!({"title": "Sweep the hall", "body": "Dust.", "source_key": "dust"});
    std::fs::write(world.repo().join("draft.json"), proposal.to_string()).unwrap();
    let first = in_terminal(&github, "draft.json");
    assert!(first.status.success(), "{first:?}");
    let filed = in_terminal(&github, kept);
    assert!(filed.status.success(), "{filed:?}");
    let said = String::from_utf8_lossy(&filed.stderr);
    assert!(
        said.contains("o/r as @keeper") && said.contains("without the bug label"),
        "{said}"
    );
    let refused = in_terminal(&github, kept);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("already carries the source key"),
        "{refused:?}"
    );
    let issues = github.issues_filed_by_command();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[1]["title"], "`greet --all`: greet: no names");
    assert!(
        issues[1]["body"]
            .as_str()
            .unwrap()
            .contains("It greets everyone.")
    );
    assert_eq!(issues[1]["labels"], json!([]));
}
