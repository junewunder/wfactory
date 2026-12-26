#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use serde_json::Value;
use test_services::command_in_world;

const COMPILED: &str = include_str!("declared_checks.txt");

fn with_the_declared_checks() -> wf::Factory {
    include!("declared_checks.txt")
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs the memory peak systemd keeps of a job however short"
)]
fn the_lines_try_checks_prints_are_the_ones_compiled_here() {
    drop(with_the_declared_checks());
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap();
    let repo = top.join("repo");
    for folder in ["repo/web", "bin"] {
        std::fs::create_dir_all(top.join(folder)).unwrap();
    }
    std::fs::write(
        repo.join("web/package.json"),
        r#"{"scripts": {"lint": "a", "test \"all\"": "a"}}"#,
    )
    .unwrap();
    os::write_program(top.join("bin/npm"), "#!/bin/sh\nexit 0\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Synthetic",
            "-c",
            "user.email=synthetic@example.invalid",
            "commit",
            "-q",
            "-m",
            "Begin",
        ],
    ] {
        let ran = Command::new("git").args(args).current_dir(&repo).status();
        assert!(ran.unwrap().success(), "{args:?}");
    }
    let path = std::env::var("PATH").unwrap();
    let starter = |args: &[&str]| {
        command_in_world(env!("CARGO_BIN_EXE_starter"), dir.path())
            .args(args)
            .current_dir(&repo)
            .env("PATH", format!("{}:{path}", top.join("bin").display()))
            .env("WF_STATE_DIR", top.join("state"))
            .output()
            .unwrap()
    };
    let tried = starter(&["--json", "try-checks", "--kind", "lint", "--kind", "tests"]);
    starter(&["job", "sweep"]);
    assert!(tried.status.success(), "{tried:?}");
    let shown: Value = serde_json::from_slice(&tried.stdout).unwrap();
    let (_, compiled) = COMPILED.split_once('\n').unwrap();
    assert_eq!(
        shown["declare"].as_str(),
        Some(compiled),
        "try-checks prints other lines than the starter compiles: put these below the first line of declared_checks.txt. {shown}"
    );
}
