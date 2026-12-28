#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use test_services::command_in_world;

const GIT_OF_2018: &str = r#"#!/bin/sh
[ "$1" = --version ] && { echo git version 2.20.1; exit; }
[ "$1 $2" = "rev-parse --path-format=absolute" ] && { shift 2; echo --path-format=absolute; exec "$REAL_GIT" rev-parse "$@"; }
case " $* " in
*" worktree list "*" -z "*) echo "error: unknown switch 'z'" >&2; exit 129 ;;
esac
exec "$REAL_GIT" "$@"
"#;

fn real_git(world: &Path) -> String {
    let found = command_in_world("sh", world)
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    String::from_utf8(found.stdout).unwrap().trim().to_owned()
}

fn wf_with_an_old_git(world: &Path, args: &[&str]) -> String {
    let bin = world.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let git = bin.join("git");
    os::write_program(&git, GIT_OF_2018).unwrap();
    let path = std::env::var("PATH").unwrap();
    let mut command = command_in_world(env!("CARGO_BIN_EXE_wf"), world);
    let of_a_session = ["WF_STATE_DIR", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"];
    for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
        command.env_remove(name);
    }
    let ran = command
        .args(args)
        .current_dir(world.join("repo"))
        .env("HOME", world)
        .env("REAL_GIT", real_git(world))
        .env("PATH", format!("{}:{path}", bin.display()))
        .output()
        .unwrap();
    assert!(!ran.status.success(), "{ran:?}");
    String::from_utf8(ran.stderr).unwrap()
}

#[test]
fn a_git_too_old_for_wf_is_named_as_the_cause_in_place_of_a_missing_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().canonicalize().unwrap();
    let repo = world.join("repo");
    let made = command_in_world("git", &world)
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let private = ["setup", "--private", "--app", "claude-code"];
    std::fs::write(
        repo.join("wf.toml"),
        "format = 1\n[check.a]\ncommand = [\"true\"]\ntime = \"1m\"\n",
    )
    .unwrap();
    for asked in [&private[..], &["run-check", "a"], &["remove"]] {
        let said = wf_with_an_old_git(&world, asked);
        assert!(
            said.contains("git is 2.20.1") && said.contains("2.36 or newer"),
            "{asked:?}: {said}"
        );
    }
}
