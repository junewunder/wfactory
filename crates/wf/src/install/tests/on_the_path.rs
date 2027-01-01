use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use super::super::{App, BeforeInstall, MCP_JSON, Written, take_out_of_a_checkout};
use super::super::{CLAUDE_SETTINGS, HooksFound, Install};
use super::CODEX_HOOKS;
use super::{gbaa, repo_with_manifest};

const EVERY_APP: [App; 4] = [App::Codex, App::Cursor, App::OpenCode, App::Gemini];

fn lantern() -> Install {
    Install::on_the_path("lantern").unwrap()
}

fn read(top: &Path, file: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(top.join(file)).unwrap()).unwrap()
}

fn files_in(top: &Path) -> Vec<String> {
    let listed = Command::new("git")
        .args(["ls-files", "--others"])
        .current_dir(top)
        .output()
        .unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    listed.lines().map(String::from).collect()
}

fn run(line: &Value, path: &Path) -> (Option<i32>, String) {
    let ran = Command::new("/bin/sh")
        .args(["-c", line.as_str().unwrap()])
        .env("PATH", path)
        .output()
        .unwrap();
    (ran.status.code(), String::from_utf8(ran.stdout).unwrap())
}

#[test]
fn a_program_on_the_path_is_started_by_every_app_with_no_launcher_and_taken_out_whole() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path();
    repo_with_manifest(top);
    let before = files_in(top);
    let installed = lantern().write_entries(top, &EVERY_APP).unwrap();
    assert_eq!(installed.done, Written::Added);
    assert_eq!(installed.launcher, Path::new("lantern"));
    assert_eq!(
        read(top, MCP_JSON)["mcpServers"]["wf"],
        json!({"command": "lantern", "args": ["mcp"]})
    );
    let written: Vec<String> = files_in(top)
        .into_iter()
        .filter(|file| !before.contains(file))
        .collect();
    assert!(
        !written.iter().any(|file| file.ends_with(".sh")),
        "{written:?}"
    );
    for file in &written {
        let text = std::fs::read_to_string(top.join(file)).unwrap();
        assert!(text.contains("lantern"), "{file}: {text}");
        assert!(!text.contains(".sh"), "{file}: {text}");
    }
    assert_eq!(lantern().hooks_in(top), HooksFound::All);
    assert!(lantern().has_cursors_own_hooks(top));
    assert!(!lantern().apps_asked_before_a_tool(top).is_empty());
    assert!(lantern().mcp_json_drift(top).is_none());
    assert!(lantern().codex_drift(top).is_none());
    let again = lantern().write_entries(top, &EVERY_APP).unwrap();
    assert_eq!(again.done, Written::Unchanged);
    assert_eq!(again.hooks.done, Written::Unchanged);

    let nothing_kept = BeforeInstall::kept_in(&top.join("none"));
    let taken_out = take_out_of_a_checkout(top, Some(&lantern()), &nothing_kept).unwrap();
    assert!(taken_out.refused.is_empty(), "{taken_out:?}");
    for change in &taken_out.changes {
        change.make(top).unwrap();
    }
    assert_eq!(files_in(top), before);
}

#[test]
fn a_program_that_is_missing_or_fails_refuses_nothing_and_codex_still_gets_json() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("repo");
    std::fs::create_dir(&top).unwrap();
    repo_with_manifest(&top);
    lantern().write_entries(&top, &EVERY_APP).unwrap();
    let hook =
        |file: &str| read(&top, file)["hooks"]["PreToolUse"][0]["hooks"][0]["command"].clone();
    let (claude, codex) = (hook(CLAUDE_SETTINGS), hook(CODEX_HOOKS));
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let nothing = || (Some(0), String::new());
    let empty_object = || (Some(0), String::from("{}\n"));
    assert_eq!(run(&claude, &bin), nothing());
    assert_eq!(run(&codex, &bin), empty_object());
    let lantern_says = |script: &str| {
        os::write_program(bin.join("lantern"), format!("#!/bin/sh\n{script}\n")).unwrap();
    };
    lantern_says("echo broken >&2; exit 2");
    assert_eq!(run(&claude, &bin), nothing());
    assert_eq!(run(&codex, &bin), empty_object());
    lantern_says("exit 0");
    assert_eq!(run(&codex, &bin), empty_object());
    lantern_says("echo \"$*\"");
    assert_eq!(
        run(&claude, &bin),
        (Some(0), String::from("hook claude-code\n"))
    );
    assert_eq!(run(&codex, &bin), (Some(0), String::from("hook codex\n")));
}

#[test]
fn a_repository_with_a_harness_of_its_own_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path();
    repo_with_manifest(top);
    gbaa().write_mcp_json(top).unwrap();
    let before = std::fs::read_to_string(top.join(MCP_JSON)).unwrap();
    let refused = lantern().write_mcp_json(top).unwrap_err().to_string();
    assert!(
        refused.contains("harness of this repository's own"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(top.join(MCP_JSON)).unwrap(), before);

    lantern_first(top);
    let refused = gbaa().write_mcp_json(top).unwrap_err().to_string();
    assert!(refused.contains("lantern"), "{refused}");
}

fn lantern_first(top: &Path) {
    std::fs::remove_file(top.join(MCP_JSON)).unwrap();
    lantern().write_mcp_json(top).unwrap();
}

#[test]
fn a_program_is_named_as_a_person_types_it() {
    for bad in ["", "bin/lantern", "a lantern"] {
        let refused = Install::on_the_path(bad).unwrap_err().to_string();
        assert!(refused.contains("installed_as"), "{refused}");
    }
}
