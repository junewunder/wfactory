#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

fn listed(repo: &Path, world: &Path, args: &[&str]) -> Vec<u8> {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf"), world)
        .args(["report", "instructions", "--checkout"])
        .arg(repo)
        .args(args)
        .current_dir(world)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

#[test]
fn plain_wf_lists_instruction_files_as_text_and_json_and_leaves_nothing_behind() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("api")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
    write("AGENTS.md", "one two three");
    write("CLAUDE.md", "@AGENTS.md");
    write("api/AGENTS.md", "one two three");

    let text = String::from_utf8(listed(&repo, temp.path(), &[])).unwrap();
    let (_, text) = text.split_once('\n').unwrap();
    assert_eq!(
        text,
        "\
Claude Code  4 words  from 2 files
Codex        3 words  from 1 file
Cursor       4 words  from 2 files

FILE           WORDS  APP                  READS  READ AS              WHEN
AGENTS.md      3      Claude Code          3      import of CLAUDE.md  in every session
                      Codex, Cursor        3      -                    in every session
CLAUDE.md      1      Claude Code, Cursor  1      -                    in every session
                      Codex                -      -                    not read
api/AGENTS.md  3      Claude Code          -      -                    not read: Claude Code reads CLAUDE.md and so not this
                      Codex                3      -                    started in api
                      Cursor               3      -                    working in api

Copies, the same text at:
3 words: AGENTS.md, api/AGENTS.md
"
    );

    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &["--json"])).unwrap();
    assert_eq!(
        json["every_session"],
        json!([
            {"app": "claude_code", "words": 4, "files": 2},
            {"app": "codex", "words": 3, "files": 1},
            {"app": "cursor", "words": 4, "files": 2},
        ])
    );
    assert_eq!(
        json["copies"],
        json!([{"words": 3, "paths": ["AGENTS.md", "api/AGENTS.md"]}])
    );
    assert_eq!(json["files"][2]["path"], "api/AGENTS.md");
    assert_eq!(
        json["files"][2]["readings"][0]["when"],
        json!({"moment": "not_read", "why": "Claude Code reads CLAUDE.md and so not this"})
    );
    assert!(!repo.join(".wf").exists());
}
