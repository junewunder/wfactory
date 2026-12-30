#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use test_services::{command_in_world, in_a_terminal};

const GIT_OF_2018: &str = r#"#!/bin/sh
[ "$1" = --version ] && { echo git version 2.20.1; exit; }
[ "$1 $2" = "rev-parse --path-format=absolute" ] && { shift 2; echo --path-format=absolute; exec "$REAL_GIT" rev-parse "$@"; }
exec "$REAL_GIT" "$@"
"#;

const GIT_OF_UBUNTU_22_04: &str = r#"#!/bin/sh
[ "$1" = --version ] && { echo git version 2.34.1; exit; }
case " $* " in
*" worktree list "*" -z "*) echo "error: unknown switch 'z'" >&2; exit 129 ;;
esac
exec "$REAL_GIT" "$@"
"#;

const HAS_A_CHECK: &str = "format = 1\n[check.a]\ncommand = [\"true\"]\ntime = \"1m\"\n";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with(git: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["bin", "home", "repo"] {
            std::fs::create_dir(world.at(folder)).unwrap();
        }
        os::write_program(world.at("bin/git"), git).unwrap();
        world.git(&["init", "-q"]);
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(path)
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.at("repo"))
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn real_git(&self) -> String {
        let found = command_in_world("sh", self.dir.path())
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        String::from_utf8(found.stdout).unwrap().trim().to_owned()
    }

    fn wf(&self, folder: &Path, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wf"), self.dir.path());
        let of_a_session = [
            "CLAUDE_CONFIG_DIR",
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
            .args(args)
            .current_dir(folder)
            .env("HOME", self.at("home"))
            .env("REAL_GIT", self.real_git())
            .env("PATH", format!("{}:{path}", self.at("bin").display()));
        command
    }
}

const SETS_UP: [&str; 4] = ["setup", "--private", "--app", "claude-code"];

#[test]
fn a_git_too_old_for_wf_is_named_as_the_cause_in_place_of_a_missing_checkout() {
    let world = World::with(GIT_OF_2018);
    let repo = world.at("repo");
    std::fs::write(repo.join("wf.toml"), HAS_A_CHECK).unwrap();
    for asked in [&SETS_UP[..], &["run-check", "a"], &["remove"]] {
        let ran = world.wf(&repo, asked).output().unwrap();
        assert!(!ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(
            said.contains("git is 2.20.1") && said.contains("2.34 or newer"),
            "{asked:?}: {said}"
        );
    }
}

#[test]
fn setup_trust_and_a_check_work_from_a_linked_worktree_with_the_git_of_ubuntu_22_04() {
    let world = World::with(GIT_OF_UBUNTU_22_04);
    let tree = world.at("tree");
    std::fs::write(world.at("repo/wf.toml"), HAS_A_CHECK).unwrap();
    world.git(&["add", "wf.toml"]);
    world.git(&["commit", "-q", "-m", "first"]);
    world.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);

    let set_up = world.wf(&tree, &SETS_UP).output().unwrap();
    assert!(set_up.status.success(), "{set_up:?}");
    assert!(world.at("repo/.wf/private/wf.toml").is_file(), "{set_up:?}");
    let trusted = in_a_terminal(world.wf(&tree, &["trust"]), "yes").unwrap();
    assert_eq!(trusted.code, Some(0), "{}", trusted.shown);
    let checked = world.wf(&tree, &["run-check", "a"]).output().unwrap();
    assert!(checked.status.success(), "{checked:?}");
}
