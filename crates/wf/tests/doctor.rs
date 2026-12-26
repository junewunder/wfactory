#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod terminal;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use terminal::in_a_terminal;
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

    fn accepted(file: &str) -> World {
        let world = World::with(file);
        let wf = lane::shell_join(&[String::from(env!("CARGO_BIN_EXE_wf-without-guides"))]);
        world.a_person_types(&format!("{wf} trust"));
        std::fs::remove_dir_all(world.at("repo/.wf")).unwrap();
        world
    }

    fn a_person_types(&self, line: &str) {
        let mut command = self.command("sh");
        command.args(["-c", line]);
        let ran = in_a_terminal(command, "yes");
        assert_eq!(ran.code, Some(0), "{line}: {}", ran.shown);
    }

    fn wf(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf-without-guides"));
        command.args(args).output().unwrap()
    }

    fn doctor(&self) -> (Option<i32>, Value) {
        let ran = self.wf(&["--json", "doctor"]);
        let told = serde_json::from_slice(&ran.stdout);
        (
            ran.status.code(),
            told.unwrap_or_else(|_| panic!("{ran:?}")),
        )
    }

    fn command(&self, program: &str) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(program, &self.at("machine"));
        command
            .current_dir(self.at("repo"))
            .env("HOME", self.at("home"))
            .env("TMPDIR", self.at("tmp"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env_remove("XDG_CONFIG_HOME");
        for name in wf::SET_BY_AN_AGENT_APP {
            command.env_remove(name);
        }
        command
    }

    fn pin_wf(&self) {
        let released = format!(
            "{}  wf-{}-x86_64-unknown-linux-musl.tar.gz\n",
            "a".repeat(64),
            env!("CARGO_PKG_VERSION")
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
    let world = World::accepted(RUNS_NOTHING_MISSING);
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
    let world = World::accepted(MISSES_A_PROGRAM);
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
        "unknown  programs: the checks, jobs and tools of wf.toml",
        "working  jobs: ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

fn about<'a>(told: &'a Value, about: &str) -> &'a Value {
    let mut findings = told["findings"].as_array().unwrap().iter();
    findings.find(|finding| finding["about"] == about).unwrap()
}

#[test]
fn a_file_held_back_is_broken_until_a_person_types_the_line_doctor_names() {
    for file in [RUNS_NOTHING_MISSING, MISSES_A_PROGRAM] {
        let world = World::with(file);
        world.pin_wf();
        let before = names_below(world.dir.path());
        let (code, told) = world.doctor();
        assert_eq!(code, Some(1), "{told}");
        let checkout = about(&told, "checkout");
        assert_eq!(checkout["stands"], "broken", "{told}");
        let evidence = checkout["evidence"].as_str().unwrap();
        assert!(evidence.contains("held back: nobody"), "{evidence}");
        assert_eq!(about(&told, "programs")["stands"], "unknown", "{told}");
        assert_eq!(names_below(world.dir.path()), before);

        let how = checkout["fix"]["by_hand"].as_str().unwrap();
        let (who, line) = how.split_once(": ").unwrap();
        assert!(who.starts_with("A person has to"), "{how}");
        world.a_person_types(line);
        let (_, told) = world.doctor();
        assert_eq!(about(&told, "checkout")["stands"], "working", "{told}");
        let is_missing = file == MISSES_A_PROGRAM;
        let programs = if is_missing { "broken" } else { "working" };
        assert_eq!(about(&told, "programs")["stands"], programs, "{told}");
    }
}

#[test]
fn a_file_whose_acceptance_cannot_be_read_is_unknown_and_no_line_is_named_that_would_fail() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    for record in names_below(&world.at("machine/trusted")) {
        std::fs::write(record, "{,").unwrap();
    }
    let (_, told) = world.doctor();
    let checkout = about(&told, "checkout");
    assert_eq!(checkout["stands"], "unknown", "{told}");
    let evidence = checkout["evidence"].as_str().unwrap();
    for part in ["held back", "cannot read "] {
        assert!(evidence.contains(part), "{part}: {evidence}");
    }
    assert_eq!(about(&told, "programs")["stands"], "unknown", "{told}");
}
