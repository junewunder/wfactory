#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use wf::{Ask, SignedDuration, Value, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn factory(state_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wfactory"));
    command
        .current_dir(state_dir)
        .env("WF_STATE_DIR", state_dir);
    for name in [
        "WF_UNIT",
        "WF_ATTEMPT",
        "WF_EFFECT",
        "WFACTORY_CODEX_MODEL",
        "WFACTORY_CODEX_SHARE",
        "WFACTORY_CODEX_REVIEWS",
        "WFACTORY_RED_BASE",
    ] {
        command.env_remove(name);
    }
    command
}

fn open_a_session(state_dir: &Path) {
    for args in [
        &["tracker", "add", "say hello"][..],
        &["tracker", "claim", "--holder", "lane"],
    ] {
        let ran = factory(state_dir).args(args).output().unwrap();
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
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
    };
    rusqlite::Connection::open(state_dir.join("state.db"))
        .unwrap()
        .execute(
            "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 1, 'session', ?1, 0)",
            [serde_json::to_string(&ask).unwrap()],
        )
        .unwrap();
}

fn tells(state_dir: &Path, told: &[Value]) -> Vec<(bool, String)> {
    let mut server = factory(state_dir)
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
    open_a_session(&state_dir);

    let answers = tells(
        &state_dir,
        &[
            json!({"try": "greet", "shows": "It greets.", "scope": "narrower", "left_out_or_added": "the shout"}),
            json!({"try": "greet", "shows": "It greets.", "scope": "narrower"}),
            json!({"try": "cd greet\ngreet", "shows": "It greets.", "scope": "as_asked"}),
        ],
    );
    let [told, nothing_left_out, two_lines] = &answers[..] else {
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
    let status = ["status", "--porcelain", "--ignored"];
    assert_eq!(git(&work_tree, &status), "");
    assert_eq!(git(&root, &status), "");
}
