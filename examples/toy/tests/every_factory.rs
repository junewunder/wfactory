#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use store::Store;
use test_services::command_in_world;
use tracker::{Runs, Tracker, Up};

struct World {
    folder: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            folder: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.at("home")).unwrap();
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder.path().join(path)
    }

    fn toy_in(&self, folder: &Path, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_toy"), self.folder.path())
            .args(args)
            .current_dir(folder)
            .env("HOME", self.at("home"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }

    fn said(&self, folder: &Path, args: &[&str]) -> String {
        let ran = self.toy_in(folder, args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn factory(&self, name: &str) -> Factory {
        let repository = self.at(name);
        let made = Command::new("git")
            .args(["init", "--quiet"])
            .arg(&repository)
            .status()
            .unwrap();
        assert!(made.success());
        self.said(&repository, &["tracker", "add", "first", "--kind", "unit"]);
        Factory { repository }
    }

    fn files(&self) -> String {
        let listed = Command::new("find")
            .args([".", "-type", "f", "-exec", "cksum", "{}", "+"])
            .current_dir(self.folder.path())
            .output()
            .unwrap();
        assert!(listed.status.success(), "{listed:?}");
        let mut lines: Vec<&str> = str::from_utf8(&listed.stdout).unwrap().lines().collect();
        lines.sort_unstable();
        lines.join("\n")
    }

    fn every_factory(&self) -> (Vec<String>, Value) {
        let elsewhere = self.at("home");
        let before = self.files();
        let text = self.said(&elsewhere, &["status", "--machine"]);
        let json = self.said(&elsewhere, &["--json", "status", "--machine"]);
        assert_eq!(self.files(), before, "looking changed a file");
        (
            text.lines().map(str::to_owned).collect(),
            serde_json::from_str(&json).unwrap(),
        )
    }
}

struct Factory {
    repository: PathBuf,
}

impl Factory {
    fn store(&self) -> Store {
        let state = self.repository.join(".wf/state.db");
        Store::open(&state, uuid::Uuid::nil()).unwrap()
    }
}

fn now() -> Timestamp {
    "2030-01-02T03:04:05Z".parse().unwrap()
}

#[test]
fn each_factory_has_a_line_and_the_one_that_needs_its_operator_comes_first() {
    let world = World::new();
    world.factory("a-quiet");
    let gone = world.factory("b-gone");
    let busy = world.factory("c-busy");
    std::fs::remove_dir_all(&gone.repository).unwrap();
    let mut open = busy.store();
    let until = now() + SignedDuration::from_hours(8);
    let up = Up {
        lanes: Some(2),
        until: tracker::StopTime::At(until),
        ..Up::default()
    };
    Runs::new(&mut open).up(&up, now()).unwrap();
    let mut tracker = Tracker::new(&mut open);
    tracker.add("second", "", "unit", now()).unwrap();
    tracker
        .claim("lane-1", SignedDuration::from_hours(100_000), now())
        .unwrap()
        .unwrap();
    world.said(
        &busy.repository,
        &["tracker", "question", "add", "Which one?"],
    );

    let (lines, json) = world.every_factory();
    assert_eq!(lines.len(), 3, "{lines:#?}");
    let first = &lines[0];
    assert!(first.starts_with("needs you: toy in "), "{first}");
    for says in [
        "/c-busy: run 1 open until 2030-01-02 ",
        "its keeper has not recorded its build yet",
        "1 of 2 lanes at work, 1 open question, 0 stuck units, 1 queued unit, disk not measured yet",
    ] {
        assert!(first.contains(says), "{says}: {first}");
    }
    assert!(
        lines[1].contains("/b-gone: its repository is gone"),
        "{lines:#?}"
    );
    assert!(
        lines[2].contains("/a-quiet: no run is open, 0 lanes at work, 0 open questions"),
        "{lines:#?}"
    );
    let factories = json["factories"].as_array().unwrap();
    let answers: Vec<&Value> = factories.iter().map(|line| &line["answer"]).collect();
    assert_eq!(answers, ["read", "gone", "read"]);
    assert_eq!(factories[0]["needs_the_operator"], true);
    assert_eq!(factories[0]["store"], open.id().to_string());
    assert_eq!(factories[0]["lanes_at_work"], 1);
    assert!(
        !world.at("home/.local/state/wf/factories").exists(),
        "a test's factory entered the list of the person who runs the tests"
    );
}

#[test]
fn a_question_for_someone_else_does_not_put_a_factory_among_those_that_need_you() {
    let world = World::new();
    let other = world.factory("a-other");
    let mine = world.factory("b-mine");
    for (factory, recipient) in [(&other, "reviewer"), (&mine, "Operator")] {
        let mut store = factory.store();
        let question = Tracker::new(&mut store)
            .add_question(
                &tracker::NewQuestion {
                    title: "Which format?",
                    ..Default::default()
                },
                now(),
            )
            .unwrap();
        tracker::record_question_recipient(&mut store, question.id, recipient, "operator", now())
            .unwrap();
    }
    let (lines, json) = world.every_factory();
    let factories = &json["factories"];
    assert!(lines[0].contains("/b-mine:"), "{lines:#?}");
    assert_eq!(factories[0]["needs_the_operator"], true);
    assert_eq!(factories[0]["open_questions"], 1);
    assert!(lines[1].contains("/a-other:"), "{lines:#?}");
    assert!(!lines[1].starts_with("needs you:"), "{lines:#?}");
    assert_eq!(factories[1]["needs_the_operator"], false);
    assert_eq!(factories[1]["open_questions"], 0);
}

#[test]
fn a_store_newer_than_this_build_is_listed_with_the_reason_beside_the_others() {
    let world = World::new();
    let newer = world.factory("a-newer");
    world.factory("b-read");
    let version = store::SCHEMA_VERSION + 1;
    rusqlite::Connection::open(newer.repository.join(".wf/state.db"))
        .unwrap()
        .pragma_update(None, "user_version", version)
        .unwrap();
    let (lines, json) = world.every_factory();
    let why = format!("its state is at schema version {version}, newer than this wf reads");
    assert!(lines[0].contains(&why), "{lines:#?}");
    assert!(lines[1].contains("/b-read: no run is open"), "{lines:#?}");
    assert_eq!(json["factories"][0]["answer"], "newer_schema");
}

#[test]
fn only_status_takes_machine_without_a_name_and_then_with_nothing_of_one_factory() {
    let world = World::new();
    let home = world.at("home");
    assert!(
        world
            .said(&home, &["status", "--machine"])
            .starts_with("no factory is listed in ")
    );
    for (args, why) in [
        (&["usage", "--machine"][..], "a value is required"),
        (&["status", "--disk", "--machine"], "takes no --since"),
    ] {
        let refused = world.toy_in(&home, args);
        assert!(!refused.status.success(), "{args:?}");
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_keeper_with_no_open_run_disables_its_own_service_and_one_that_cannot_open_its_store_does_not()
{
    let world = World::new();
    let factory = world.factory("one");
    let (bin, asked) = (world.at("bin"), world.at("asked"));
    std::fs::create_dir(&bin).unwrap();
    os::write_program(
        bin.join("systemctl"),
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", asked.display()),
    )
    .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let keep = || {
        std::fs::write(&asked, "").unwrap();
        let ended = command_in_world(env!("CARGO_BIN_EXE_toy"), world.folder.path())
            .arg("keep")
            .current_dir(&factory.repository)
            .env("HOME", world.at("home"))
            .env_remove("XDG_CONFIG_HOME")
            .env("PATH", &path)
            .output()
            .unwrap();
        let disabled: Vec<String> = std::fs::read_to_string(&asked)
            .unwrap()
            .lines()
            .filter(|call| call.contains("disable"))
            .map(String::from)
            .collect();
        (ended, disabled)
    };
    let (ended, disabled) = keep();
    assert_eq!(ended.status.code(), Some(0), "{ended:?}");
    assert!(
        matches!(&disabled[..], [call] if call.starts_with("--user disable --no-reload --quiet") && call.contains(" wf-keeper-")),
        "{disabled:?}"
    );

    factory
        .store()
        .sql()
        .unwrap()
        .pragma_update(None, "user_version", store::SCHEMA_VERSION + 1)
        .unwrap();
    let (ended, disabled) = keep();
    assert_eq!(
        ended.status.code(),
        Some(i32::from(os::WAIT_FOR_OWNER_EXIT)),
        "{ended:?}"
    );
    assert_eq!(disabled, [""; 0]);
}
