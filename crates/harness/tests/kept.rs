#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use support::{git, logged, told, wfactory};
use wf::{Value, json};

fn hook_says(state: &Path, repo: &Path, command: &str) -> Option<String> {
    let mut hook = wfactory(state);
    hook.args(["hook", "claude-code"])
        .current_dir(repo)
        .env("WF_STATE_DIR", state);
    let input = json!({
        "session_id": "s1",
        "cwd": repo,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    let output = told(hook, &input);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    if output.stdout.is_empty() {
        return None;
    }
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let answer = &answer["hookSpecificOutput"];
    assert!(answer["permissionDecision"].is_null(), "{answer}");
    Some(answer["additionalContext"].as_str().unwrap().to_owned())
}

fn kept(state: &Path, repo: &Path, args: &[&str]) -> Value {
    let output = wfactory(state)
        .args(["--json", "kept"])
        .args(args)
        .current_dir(repo)
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_command_a_session_is_told_brings_back_what_its_reset_and_clean_threw_away() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let repo = world.path().canonicalize().unwrap().join("a repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("tracked"), "committed").unwrap();
    git(&repo, &["add", "tracked"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let throws_away = "git reset --hard && git clean -fd";
    assert_eq!(hook_says(&state, &repo, throws_away), None);

    std::fs::write(repo.join("tracked"), "changed").unwrap();
    std::fs::write(repo.join("loose"), "untracked").unwrap();
    let before = git(&repo, &["status", "--porcelain"]);
    let said = hook_says(&state, &repo, throws_away).unwrap();
    assert_eq!(said.lines().count(), 1, "{said}");
    git(&repo, &["reset", "-q", "--hard"]);
    git(&repo, &["clean", "-q", "-fd"]);

    let listed = kept(&state, &repo, &["list"]);
    let [copy] = listed.as_array().unwrap().as_slice() else {
        panic!("not one copy: {listed}");
    };
    assert_eq!(copy["files"], json!(["loose", "tracked"]));
    assert_eq!(copy["session"], "s1");
    assert_eq!(copy["command"], throws_away);

    let (_, command) = said.split_once("run: ").unwrap();
    let ran = support::in_the_shell_of(world.path(), &state, None, command)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{command}: {ran:?}");
    assert_eq!(git(&repo, &["status", "--porcelain"]), before);
    assert_eq!(std::fs::read(repo.join("tracked")).unwrap(), b"changed");
    assert_eq!(std::fs::read(repo.join("loose")).unwrap(), b"untracked");

    let id = copy["id"].as_str().unwrap();
    kept(&state, &repo, &["drop", id]);
    assert_eq!(kept(&state, &repo, &["list"]), json!([]));
    let fired = logged(&state, "guard.fired");
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0]["guard"], "uncommitted");
}
