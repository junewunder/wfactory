#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use support::git;
use wf::{Ask, SignedDuration, Value, json};

fn factory(state_dir: &Path, trial: &str) -> Command {
    let mut command = support::wfactory(state_dir);
    command
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir)
        .env("WFACTORY_TRIAL", trial);
    command
}

fn open_a_session(state_dir: &Path, trial: &str) {
    let kind = if trial == "on" { "trial" } else { "issue" };
    for args in [
        &["tracker", "add", "say hello", "--kind", kind][..],
        &["tracker", "claim", "--holder", "lane"],
    ] {
        let ran = factory(state_dir, trial).args(args).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    let ask = Ask {
        prompt: String::from("Say hello."),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    rusqlite::Connection::open(state_dir.join("state.db"))
        .unwrap()
        .execute(
            "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 1, 'session', ?1, 0)",
            [serde_json::to_string(&ask).unwrap()],
        )
        .unwrap();
}

fn tells(state_dir: &Path, trial: &str, told: &[Value]) -> Vec<(bool, String)> {
    let mut server = factory(state_dir, trial)
        .arg("mcp")
        .envs([("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    for (id, arguments) in told.iter().enumerate() {
        let call = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": "tell_owner", "arguments": arguments}
        });
        writeln!(stdin, "{call}").unwrap();
    }
    drop(stdin);
    let served = server.wait_with_output().unwrap();
    String::from_utf8(served.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let answer: Value = serde_json::from_str(line).unwrap();
            let result = &answer["result"];
            (
                result["isError"]
                    .as_bool()
                    .unwrap_or_else(|| panic!("{answer}")),
                result["content"][0]["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_session_tells_the_owner_through_its_server_and_git_status_stays_clean() {
    tells_the_owner("off");
}

#[test]
fn a_trial_session_is_offered_the_same_tool() {
    tells_the_owner("on");
}

fn tells_the_owner(trial: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (root, state_dir) = (dir.path().join("root"), dir.path().join("state"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "seed"]);
    let work_tree = state_dir.join("work").join("unit-1-a1");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            work_tree.to_str().unwrap(),
        ],
    );
    open_a_session(&state_dir, trial);

    let answers = tells(
        &state_dir,
        trial,
        &[
            json!({"try": "greet", "shows": "It greets.", "scope": "narrower", "left_out_or_added": "the shout", "picked": []}),
            json!({"try": "greet", "shows": "It greets.", "scope": "narrower", "picked": []}),
            json!({"try": "cd greet\ngreet", "shows": "It greets.", "scope": "as_asked", "picked": []}),
            json!({"try": "greet", "shows": "It greets.", "scope": "as_asked"}),
        ],
    );
    let [told, nothing_left_out, two_lines, no_picks] = &answers[..] else {
        panic!("{answers:?}");
    };
    assert!(!told.0, "{told:?}");
    assert!(
        nothing_left_out.0 && nothing_left_out.1.contains("left_out_or_added"),
        "{nothing_left_out:?}"
    );
    assert!(
        two_lines.0 && two_lines.1.starts_with("try "),
        "{two_lines:?}"
    );
    assert!(
        no_picks.0 && no_picks.1.contains("picked is missing"),
        "{no_picks:?}"
    );
    let status = ["status", "--porcelain", "--ignored"];
    assert_eq!(git(&work_tree, &status), "");
    assert_eq!(git(&root, &status), "");
}
