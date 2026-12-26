#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const RUNS_NOTHING_MISSING: &str =
    "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";
const MISSES_A_PROGRAM: &str =
    "format = 1\n\n[check.lint]\ncommand = \"no-such-lint --all\"\ntime = \"1m\"\n";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with(file: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["repo", "machine", "home/.config/wf", "tmp"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(world.at("repo"))
            .status();
        assert!(git.unwrap().success());
        std::fs::write(world.at("repo/wf.toml"), file).unwrap();
        std::fs::write(
            world.at("home/.config/wf/machine.toml"),
            "job_runner = \"supervisor\"\n",
        )
        .unwrap();
        os::write_program(world.at("bin/claude"), "#!/bin/sh\n").unwrap();
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn wf(&self, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        command_in_world(env!("CARGO_BIN_EXE_wf"), &self.at("machine"))
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at("home"))
            .env("TMPDIR", self.at("tmp"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }

    fn pin_wf(&self) {
        let released = format!(
            "{}  wf-0.2.0-x86_64-unknown-linux-musl.tar.gz\n",
            "a".repeat(64)
        );
        std::fs::write(self.at("SHA256SUMS"), released).unwrap();
        let wrote = self.wf(&["write-launcher", "../SHA256SUMS"]);
        assert!(wrote.status.success(), "{wrote:?}");
        let entry = json!({"mcpServers": {"wf": {"command": "sh", "args": ["wf.sh", "mcp"]}}});
        std::fs::write(self.at("repo/.mcp.json"), entry.to_string()).unwrap();
    }
}

fn names_below(folder: &Path) -> Vec<PathBuf> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            names.extend(names_below(&path));
        }
        names.push(path);
    }
    names.sort();
    names
}

#[test]
fn a_working_harness_is_one_line_and_the_repository_gets_no_state() {
    let world = World::with(RUNS_NOTHING_MISSING);
    world.pin_wf();
    let before = names_below(world.dir.path());
    let ran = world.wf(&["doctor"]);
    let said = String::from_utf8(ran.stdout.clone()).unwrap();
    assert_eq!(ran.status.code(), Some(0), "{ran:?}");
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.starts_with("wf: this harness works here: "), "{said}");
    assert!(!world.at("repo/.wf").exists());
    assert_eq!(names_below(world.dir.path()), before);
}

#[test]
fn three_faults_are_told_in_one_run_where_status_stops_at_the_store() {
    let world = World::with(MISSES_A_PROGRAM);
    std::fs::create_dir(world.at("repo/.wf")).unwrap();
    std::fs::write(world.at("repo/.wf/state.db"), "no store ".repeat(999)).unwrap();
    std::fs::write(world.at("repo/.mcp.json"), "{,").unwrap();
    let before = names_below(world.dir.path());
    let ran = world.wf(&["--json", "doctor"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(told["works"], false);
    let broken: Vec<&Value> = told["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["stands"] == "broken")
        .collect();
    let about: Vec<&Value> = broken.iter().map(|finding| &finding["about"]).collect();
    assert_eq!(about, ["server", "state directory", "programs"], "{told}");
    for finding in broken {
        let fix = finding["fix"].as_object().unwrap();
        assert!(
            fix.contains_key("run") || fix.contains_key("by_hand"),
            "{finding}"
        );
    }
    assert_eq!(names_below(world.dir.path()), before);
    assert_eq!(world.wf(&["status"]).status.code(), Some(1));
}

#[test]
fn a_harness_file_with_a_mistake_is_told_beside_the_rest() {
    let world = World::with("format = 1\n\n[check.lint]\ntime = 5\n");
    let ran = world.wf(&["doctor"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    for part in [
        "broken   checkout: ",
        "wf.toml:4: check.lint.time",
        "unknown  programs: the checks and jobs of wf.toml",
        "working  jobs: ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}
