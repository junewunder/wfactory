#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use support::{hooked, logged};
use wf::{Value, json};

const STEP: Option<[&str; 3]> = Some(["1", "2", "7"]);

fn answer(state: &Path, step: Option<[&str; 3]>, folder: &Path, command: &str) -> Value {
    let input = json!({
        "session_id": "s1",
        "cwd": folder,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": "Try it"},
    });
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let output = hooked(&checkout, state, step, &input);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    if wf::log_path(state).exists() {
        assert_eq!(logged(state, "guard.broke"), [Value::Null; 0], "{command}");
    }
    serde_json::from_slice(&output.stdout).unwrap_or_default()
}

#[test]
fn a_lanes_session_is_told_who_writes_to_github_and_another_session_is_not_stopped() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    support::make_an_empty_state(&state);
    support::git(world.path(), &["init", "-q", "clone"]);
    let clone = world.path().join("clone");
    let hub = "https://example.invalid/o/r";
    support::git(&clone, &["remote", "add", "origin", hub]);
    for (command, wfs_part) in [
        (
            "git push origin HEAD:main",
            "wf pushes a lane's work itself",
        ),
        ("gh pr create --fill", "wf writes to pull requests itself"),
        (
            "gh api repos/o/r/issues -f title=x",
            "wf makes a lane's writes",
        ),
    ] {
        let refused = answer(&state, STEP, &clone, command);
        let refused = &refused["hookSpecificOutput"];
        assert_eq!(refused["permissionDecision"], "deny", "{command}");
        let said = refused["permissionDecisionReason"].as_str().unwrap();
        assert!(said.contains(wfs_part), "{command}: {said}");
        assert_eq!(answer(&state, None, &clone, command), Value::Null);
    }
    let fired = logged(&state, "guard.fired");
    assert_eq!(fired.len(), 3, "{fired:#?}");
    assert!(fired.iter().all(|fired| fired["guard"] == "left-to-wf"));
}

#[test]
fn a_lanes_session_pushes_to_a_fixture_in_a_temporary_folder() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    support::make_an_empty_state(&state);
    support::git(world.path(), &["init", "-q", "--bare", "remote"]);
    support::git(world.path(), &["clone", "-q", "remote", "clone"]);
    let push = format!(
        "cd {} && git push origin HEAD:main",
        world.path().join("clone").display()
    );
    assert_eq!(answer(&state, STEP, Path::new("/"), &push), Value::Null);
}
