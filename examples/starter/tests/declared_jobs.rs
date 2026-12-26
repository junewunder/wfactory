#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

const COMPILED: &str = include_str!("declared_jobs.txt");
const TYPED: [&str; 4] = [
    r#"make "it's" 'the "whole" \ thing' 2>&1 | tail -20"#,
    "cd web && LEVEL=2 npm test -- 'a\nb'",
    "git fsck --full --no-progress | tail -3",
    "deploy --key /home/ada/key",
];

fn with_the_declared_jobs() -> wf::Factory {
    include!("declared_jobs.txt")
}

#[test]
fn the_lines_heavy_commands_prints_are_the_ones_compiled_here() {
    drop(with_the_declared_jobs());
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join("web")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let transcripts = dir.path().join("transcripts");
    std::fs::create_dir(&transcripts).unwrap();
    for session in 1..=4 {
        let mut text = String::new();
        for (nth, command) in TYPED.iter().enumerate().skip(session / 4) {
            let id = format!("toolu_{session}_{nth}");
            let asked = json!({
                "type": "assistant", "cwd": repo, "timestamp": format!("2026-01-02T03:0{nth}:00Z"),
                "message": {"content": [
                    {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}}
                ]},
            });
            let answered = json!({
                "type": "user", "timestamp": format!("2026-01-02T03:0{nth}:3{nth}Z"),
                "message": {"content": [
                    {"type": "tool_result", "tool_use_id": id, "is_error": false, "content": "ok"}
                ]},
            });
            text.push_str(&format!("{asked}\n{answered}\n"));
        }
        std::fs::write(transcripts.join(format!("{session}.jsonl")), text).unwrap();
    }
    let reported = command_in_world(env!("CARGO_BIN_EXE_starter"), dir.path())
        .args(["--json", "report", "heavy-commands", "--transcripts"])
        .arg(&transcripts)
        .current_dir(&repo)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(reported.status.success(), "{reported:?}");
    let shown: Value = serde_json::from_slice(&reported.stdout).unwrap();
    let printed: String = shown["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["declare"].as_str().unwrap())
        .collect();
    let (_, compiled) = COMPILED.split_once('\n').unwrap();
    assert_eq!(
        printed, compiled,
        "heavy-commands prints other lines than the starter compiles: put these below the first line of declared_jobs.txt:\n{printed}"
    );
}
