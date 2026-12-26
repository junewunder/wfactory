#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const NO_STATE_EXIT: i32 = 4;

const ONLY_READ: &[&[&str]] = &[
    &["status"],
    &["status", "--disk"],
    &["news"],
    &["usage"],
    &["checks"],
    &["verified"],
    &["needed-checks"],
    &["log"],
    &["find", "word"],
    &["session", "1"],
    &["tracker", "list"],
    &["tracker", "show", "1"],
    &["tracker", "steps", "1"],
    &["tracker", "when", "1"],
    &["tracker", "question", "list"],
    &["job", "list"],
    &["job", "show", "1"],
    &["job", "room"],
    &["job", "earlier", "--", "true"],
    &["schedule", "list"],
    &["settings", "list"],
    &["at", "list"],
    &["cache", "list"],
    &["scratch", "list"],
    &["report", "tools"],
    &["report", "decisions"],
];

struct World {
    folder: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            folder: tempfile::tempdir().unwrap(),
        };
        for name in ["machine", "home", "plain"] {
            std::fs::create_dir(world.at(name)).unwrap();
        }
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(path)
    }

    fn repository(&self) -> PathBuf {
        let repository = self.at("repository");
        let git = |args: &[&str]| {
            let ran = Command::new("git").args(args).output().unwrap();
            assert!(ran.status.success(), "git {args:?}: {ran:?}");
        };
        let top = repository.to_str().unwrap();
        git(&["init", "--quiet", top]);
        repository
    }

    fn toy(&self, folder: &Path, args: &[&str]) -> Command {
        let mut toy = command_in_world(env!("CARGO_BIN_EXE_toy"), &self.at("machine"));
        toy.args(args)
            .current_dir(folder)
            .env("HOME", self.at("home"))
            .env_remove("XDG_CONFIG_HOME");
        toy
    }

    fn runs(&self, folder: &Path, args: &[&str]) -> Output {
        self.toy(folder, args).output().unwrap()
    }

    fn answers(&self, folder: &Path, args: &[&str]) -> Value {
        let ran = self.runs(folder, &[&["--json"], args].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn refusal(ran: &Output) -> String {
    assert_eq!(ran.status.code(), Some(NO_STATE_EXIT), "{ran:?}");
    String::from_utf8(ran.stderr.clone()).unwrap()
}

#[test]
fn a_command_that_only_reads_fails_where_there_is_no_state_and_leaves_nothing_behind() {
    let world = World::new();
    let (plain, repository) = (world.at("plain"), world.repository());
    for (folder, holds, why) in [
        (&plain, &[][..], "in the current directory"),
        (
            &repository,
            &[".git"][..],
            "in this repository's main checkout",
        ),
    ] {
        for args in ONLY_READ {
            let ran = world.runs(folder, args);
            let said = refusal(&ran);
            assert!(ran.stdout.is_empty(), "{args:?}: {ran:?}");
            for part in [folder.join(".wf").to_str().unwrap(), why, "tracker add"] {
                assert!(said.contains(part), "{args:?}: {part}: {said}");
            }
            assert_eq!(names_in(folder), holds, "{args:?}");
        }
    }
}

#[test]
fn a_mistyped_state_directory_is_named_with_what_gave_it() {
    let world = World::new();
    let plain = world.at("plain");
    let mistyped = world.at("mistyped");
    let by_flag = world.runs(
        &plain,
        &["--state-dir", mistyped.to_str().unwrap(), "status"],
    );
    let by_variable = world
        .toy(&plain, &["status"])
        .env("WF_STATE_DIR", &mistyped)
        .output()
        .unwrap();
    for (ran, why) in [
        (by_flag, "--state-dir names"),
        (by_variable, "WF_STATE_DIR names"),
    ] {
        let said = refusal(&ran);
        assert!(said.contains(mistyped.to_str().unwrap()), "{said}");
        assert!(said.contains(&format!("which {why}")), "{said}");
    }
    assert!(!mistyped.exists());

    let home = world.at("home");
    let said = refusal(&world.runs(&plain, &["--state-dir", "../home", "status"]));
    assert!(said.contains("holds no state.db"), "{said}");
    let said = refusal(&world.runs(&plain, &["--state-dir", "../home", "log"]));
    assert!(said.contains("holds no state.db and no log.db"), "{said}");
    assert!(names_in(&home).is_empty());
}

#[test]
fn what_was_logged_before_anything_made_a_state_can_be_read() {
    let world = World::new();
    let repository = world.repository();
    assert!(world.runs(&repository, &["state-dir"]).status.success());
    let state = repository.join(".wf");
    assert!(state.join("log.db").is_file());
    let logged = world.answers(&repository, &["log", "--level", "debug"]);
    let ended = |row: &Value| row["name"] == "cmd.end";
    assert!(logged.as_array().unwrap().iter().any(ended), "{logged}");
    world.answers(&repository, &["report", "tools"]);
    for args in [&["status"][..], &["report", "decisions"]] {
        let said = refusal(&world.runs(&repository, args));
        assert!(said.contains("holds no state.db."), "{args:?}: {said}");
    }
    assert!(!state.join("state.db").exists());
}

#[test]
fn with_json_the_missing_state_is_one_object_on_stdout() {
    let world = World::new();
    let plain = world.at("plain");
    let ran = world.runs(&plain, &["--json", "status"]);
    refusal(&ran);
    let mut shown: Value = serde_json::from_slice(&ran.stdout).unwrap();
    let message = shown["no_state"]["message"].take();
    assert!(message.as_str().unwrap().contains("no factory state"));
    assert_eq!(
        shown,
        json!({"no_state": {
            "state_dir": plain.join(".wf"),
            "chosen_by": "current_directory",
            "directory_exists": false,
            "made_by": ["tracker add", "job run", "mcp --install", "up", "lane"],
            "message": null,
        }})
    );
}

#[test]
fn tracker_add_makes_the_state_and_status_then_answers() {
    let world = World::new();
    let repository = world.repository();
    world.answers(&repository, &["tracker", "add", "first", "--kind", "unit"]);
    assert!(repository.join(".wf/state.db").is_file());
    let status = world.answers(&repository, &["status"]);
    assert_eq!(status["counts"]["queued"], 1, "{status}");
}

#[test]
fn a_state_with_no_units_answers_as_an_idle_factory() {
    let world = World::new();
    let repository = world.repository();
    let state = repository.join(".wf");
    std::fs::create_dir(&state).unwrap();
    drop(store::Store::open(&state.join("state.db"), uuid::Uuid::now_v7()).unwrap());
    let ran = world.runs(&repository, &["status"]);
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(said.contains("units: none"), "{said}");
    assert_eq!(world.answers(&repository, &["tracker", "list"]), json!([]));
}

#[test]
fn what_needs_no_state_still_answers_without_one() {
    let world = World::new();
    let repository = world.repository();
    let released = format!(
        "{}  wf-0.2.0-x86_64-unknown-linux-musl.tar.gz\n",
        "a".repeat(64)
    );
    std::fs::write(repository.join("SHA256SUMS"), released).unwrap();
    for args in [
        &["state-dir"][..],
        &["machine", "show"],
        &["hosts", "list"],
        &["repo-checks"],
        &["setup"],
        &["report", "instructions"],
        &["write-launcher", "SHA256SUMS"],
    ] {
        let ran = world.runs(&repository, args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        assert!(!repository.join(".wf/state.db").exists(), "{args:?}");
    }
}
