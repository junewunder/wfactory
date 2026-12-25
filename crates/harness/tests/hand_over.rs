#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::github::GitHub;
use support::{git, succeeds};
use wf::{Value, json};

const BRANCH: &str = "chat/notes";

fn opens_from_a_chat(github: &GitHub) {
    let repo = github.world.repo();
    git(&repo, &["checkout", "-q", "-b", BRANCH]);
    std::fs::write(repo.join("notes.txt"), "from a chat\n").unwrap();
    git(&repo, &["add", "notes.txt"]);
    git(&repo, &["commit", "-q", "-m", "notes from a chat"]);
    git(&repo, &["push", "-q", "origin", BRANCH]);
    git(&repo, &["checkout", "-q", "main"]);
    let at = github.world.at("gh/pr/1");
    std::fs::create_dir_all(&at).unwrap();
    for (file, text) in [
        ("branch", BRANCH),
        ("state", "OPEN"),
        ("merge_commit", ""),
        ("title", "Notes from a chat"),
        ("body", ""),
    ] {
        std::fs::write(at.join(file), text).unwrap();
    }
}

fn state_on_github(github: &GitHub) -> String {
    let state = std::fs::read_to_string(github.world.at("gh/pr/1/state")).unwrap();
    state.trim().to_owned()
}

#[test]
fn a_chats_pull_request_lands_after_one_command_and_starts_no_unit() {
    let github = GitHub::with_a_ready_issue();
    opens_from_a_chat(&github);
    let said = github.runs(&["hand-over", "1"]).output().unwrap();
    assert!(said.status.success(), "{said:?}");
    let said = String::from_utf8(said.stdout).unwrap();
    assert!(
        said.contains("No stack lander runs for main on any machine"),
        "{said}"
    );
    let landed = github.runs(&["stack-lander", "--once"]).output().unwrap();
    let landed = String::from_utf8(landed.stdout).unwrap();
    assert!(landed.starts_with("landed #1 at "), "{landed}");
    let origin = github.world.at("origin.git");
    assert_eq!(git(&origin, &["show", "main:notes.txt"]), "from a chat");
    succeeds(github.runs(&["tracker", "list"]));
    assert_eq!(github.units(), Vec::<Value>::new());
}

#[test]
fn a_chat_session_hands_over_with_a_tool_and_is_told_what_is_refused() {
    let github = GitHub::with_a_ready_issue();
    opens_from_a_chat(&github);
    let hands_over = || {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "hand_over", "arguments": {"number": 1}},
        });
        let output = support::told(github.runs(&["mcp"]), &call);
        let said = String::from_utf8(output.stdout).unwrap();
        let reply: Value = serde_json::from_str(said.lines().next().unwrap()).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let refused = reply["result"]["isError"] == json!(true);
        (refused, text.to_owned())
    };
    std::fs::write(github.world.at("gh/pr/1/draft"), "").unwrap();
    let (refused, why) = hands_over();
    assert!(refused && why.contains("it is a draft"), "{why}");
    std::fs::remove_file(github.world.at("gh/pr/1/draft")).unwrap();
    let (refused, said) = hands_over();
    assert!(!refused && said.contains("#1 waits"), "{said}");
    assert_eq!(state_on_github(&github), "OPEN");
}

#[test]
fn a_stack_lander_lands_nothing_under_the_job_supervisor_also_when_a_runs_keeper_started_it() {
    let github = GitHub::with_a_ready_issue();
    opens_from_a_chat(&github);
    succeeds(github.runs(&["hand-over", "1"]));
    let config = github.world.at("config-of-a-supervisor");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    std::fs::write(
        config.join("wf/machine.toml"),
        "job_runner = \"supervisor\"\n",
    )
    .unwrap();
    for args in [
        &["stack-lander", "--once"][..],
        &["stack-lander", "--once", "--run", "1"],
    ] {
        let mut lander = github.runs(args);
        let ended = lander.env("XDG_CONFIG_HOME", &config).output().unwrap();
        assert!(!ended.status.success(), "{args:?}: {ended:?}");
        let said = String::from_utf8(ended.stderr).unwrap();
        assert!(
            said.contains("the lander landed nothing: up, lanes and landers need Linux"),
            "{args:?}: {said}"
        );
    }
    assert_eq!(state_on_github(&github), "OPEN");
}
