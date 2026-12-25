#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

const CHECK: &str = "just check";

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, checkout.root().join(".gitignore")).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", ".gitignore"],
            &["commit", "-q", "-m", "seed"],
        ] {
            git(&checkout.root(), args);
        }
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn folder_of(&self, checkout: &Path) -> PathBuf {
        self.config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(checkout))
    }

    fn ran_the_check(&self, path: &Path, session: &str, by_subagent: bool) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = json!({
            "type": "assistant", "uuid": "line", "sessionId": session, "entrypoint": "cli",
            "timestamp": "2026-01-01T00:00:00Z", "isSidechain": by_subagent, "cwd": self.root(),
            "message": {"model": "a-model", "content": [
                {"type": "tool_use", "id": "call", "name": "Bash", "input": {"command": CHECK}}
            ]},
        });
        std::fs::write(path, format!("{line}\n")).unwrap();
    }

    fn friction(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .arg("friction")
            .args(args)
            .current_dir(self.dir.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn listed(&self, args: &[&str]) -> Value {
        answers(self.friction(&[&["list", "--json"], args].concat()))
    }
}

fn three_opened_sessions() -> Checkout {
    let checkout = Checkout::new();
    let folder = checkout.folder_of(&checkout.root());
    checkout.ran_the_check(&folder.join("a.jsonl"), "a", false);
    checkout.ran_the_check(&folder.join("b.jsonl"), "b", false);
    let worktree = checkout.root().join("beside");
    let path = worktree.display().to_string();
    git(
        &checkout.root(),
        &["worktree", "add", "-q", "--detach", path.as_str()],
    );
    let folder = checkout.folder_of(&worktree);
    checkout.ran_the_check(&folder.join("c.jsonl"), "c", false);
    checkout
}

#[test]
fn a_command_three_opened_sessions_repeat_is_listed_in_a_repository_with_no_unit() {
    let checkout = three_opened_sessions();
    let folder = checkout.folder_of(&checkout.root());
    for n in 0..5 {
        let subagent = folder.join(format!("a/subagents/agent-{n}.jsonl"));
        checkout.ran_the_check(&subagent, "a", true);
    }
    checkout.ran_the_check(&folder.join("agent-beside.jsonl"), "b", true);
    let listed = checkout.listed(&[]);
    let found = &listed["friction"][0];
    assert_eq!(found["title"], CHECK);
    assert_eq!(
        (&found["sessions"], &found["units"], &found["calls"]),
        (&json!(3), &json!(0), &json!(9))
    );
    assert_eq!(
        found["by_group"],
        json!({
            "lanes": {"sessions": 0, "sessions_judged": 0},
            "opened": {"sessions": 3, "sessions_judged": 3},
        })
    );
    let lanes = succeeds(checkout.friction(&["list", "--sessions", "lanes"]));
    assert_eq!(
        String::from_utf8(lanes.stdout).unwrap(),
        "no sessions in this period\n"
    );
}

#[test]
fn every_friction_command_reads_the_sessions_someone_opened() {
    let checkout = three_opened_sessions();
    let listed = checkout.listed(&["--sessions", "opened"]);
    let name = listed["friction"][0]["name"].as_str().unwrap();
    assert_eq!(
        answers(checkout.friction(&["show", name, "--json"]))["sessions"],
        3
    );
    let sample = answers(checkout.friction(&["sample", name, "--to", "sample.txt", "--json"]));
    assert_eq!(sample["sessions"], 3);
    let draft = [
        "draft",
        name,
        "--to",
        "draft.md",
        "--min-sessions",
        "3",
        "--json",
    ];
    assert_eq!(answers(checkout.friction(&draft))["sessions"], 3);
    let compared = answers(checkout.friction(&[
        "compare",
        name,
        "--before",
        "2025-12-31T00:00:00Z..2026-01-02T00:00:00Z",
        "--after",
        "2026-01-02T00:00:00Z..2026-01-03T00:00:00Z",
        "--json",
    ]));
    assert_eq!(compared["before"]["by_group"]["opened"]["sessions"], 3);
}

#[test]
fn a_lanes_session_is_not_one_someone_opened_wherever_its_transcript_is() {
    let checkout = three_opened_sessions();
    let state = checkout.root().join(".wf");
    std::fs::create_dir_all(&state).unwrap();
    let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, || {
        tracing::info!(
            name: "worker.selected",
            unit = 3, attempt = 1, job = 70, session = "b", provider = "claude",
            "worker.selected"
        );
    });
    drop(guard);
    assert_eq!(checkout.listed(&[])["friction"][0]["sessions"], 2);
}
