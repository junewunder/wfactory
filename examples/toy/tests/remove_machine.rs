#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const TOY: &str = env!("CARGO_BIN_EXE_toy");
const WF: &str = env!("CARGO_BIN_EXE_toy-wf");
const REMOVE: &[&str] = &["remove", "--machine", "--yes"];

struct World(tempfile::TempDir);

fn files(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut tree = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            tree.extend(files(&path));
            tree.insert(path, None);
        } else {
            tree.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    tree
}

fn wrote(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn success(ran: Output) -> String {
    assert!(ran.status.success(), "{ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

impl World {
    fn new() -> Self {
        let world = Self(tempfile::tempdir().unwrap());
        fs::create_dir(world.at("home")).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, program: &str, here: &str) -> Command {
        let mut command = command_in_world(program, self.0.path());
        for var in [
            os::ADMISSION_DIR_ENV,
            "XDG_CACHE_HOME",
            "WF_SERVICE_DIR",
            "WF_USAGE_FILE",
            "WF_GITHUB_FILE",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
        ] {
            command.env_remove(var);
        }
        command
            .current_dir(self.at(here))
            .env("HOME", self.at("home"))
            .env(test_services::RUNTIME_DIR_ENV, self.at("runtime"));
        command
    }

    fn repository(&self, name: &str, state: Option<&str>) {
        success(
            self.command("git", "")
                .args(["init", "-q", name])
                .output()
                .unwrap(),
        );
        let mut add = self.command(TOY, name);
        if let Some(state) = state {
            add.env("WF_STATE_DIR", self.at(state));
        }
        success(add.args(["tracker", "add", "one"]).output().unwrap());
    }

    fn run(&self, program: &str, here: &str, args: &[&str]) -> Output {
        self.command(program, here).args(args).output().unwrap()
    }

    fn refuses(&self, why: &str) {
        let before = files(self.0.path());
        let ran = self.run(TOY, "first", REMOVE);
        assert!(!ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(said.contains(why) && said.contains("other"), "{said}");
        assert!(files(self.0.path()) == before, "a refusal changed a file");
    }
}

#[test]
fn after_three_repositories_the_two_left_keep_every_byte_and_the_home_is_as_it_began() {
    let world = World::new();
    let home = world.at("home");
    let cache = format!(
        ".cache/wf/wf-1.2-x86_64-unknown-linux-musl-{}",
        "a".repeat(64)
    );
    for other in [
        ".local/bin/wf",
        ".local/state/wf/other.json",
        ".local/state/wf/factories/other.json",
        ".config/wf/other.toml",
        ".cache/wf/builds/abcd-ef",
        ".cache/wf/wf-other/wf",
        &format!("{cache}/other"),
    ] {
        wrote(&home.join(other), "another program");
    }
    let original = files(&home);
    world.repository("first", None);
    world.repository("gone", None);
    world.repository("other repo", Some("external state"));
    fs::remove_dir_all(world.at("gone")).unwrap();
    success(world.run(TOY, "first", &["install"]));
    success(world.run(TOY, "first", &["machine", "set", "slots.heavy", "2"]));
    wrote(&home.join(&cache).join("wf"), "fetched");
    for file in [
        "usage.json",
        "usage.json.codex",
        "github.json",
        "github-outage.json",
    ] {
        wrote(&home.join(".local/state/wf").join(file), "{}");
    }
    let github = home.join(".local/state/wf/github.json");
    for extension in [
        "visibility.json",
        "visibility.lock",
        &format!("titles-{}.asked.lock", "d".repeat(64)),
    ] {
        wrote(&github.with_added_extension(extension), "{}");
    }
    let before = files(world.0.path());
    let preview = success(world.run(TOY, "first", &["remove", "--machine"]));
    assert!(
        files(world.0.path()) == before,
        "the preview changed a file"
    );
    for what in [
        "first",
        "other repo",
        "external state",
        "machine.toml",
        ".local/bin/toy",
        "usage.json.codex",
        "github-outage.json",
        &cache,
    ] {
        assert!(preview.contains(what), "missing {what} in {preview}");
    }
    assert!(!preview.contains("gone"), "{preview}");
    assert_eq!(preview.matches("wf remove").count(), 2, "{preview}");
    let removed = success(world.run(WF, "", REMOVE));
    assert!(removed.contains("other repo"), "{removed}");
    let after = files(world.0.path());
    assert!(
        before
            .iter()
            .filter(|(path, _)| !path.starts_with(&home))
            .eq(after.iter().filter(|(path, _)| !path.starts_with(&home))),
        "a repository changed"
    );
    assert_eq!(files(&home), original);
}

#[test]
fn an_empty_home_is_empty_again_including_the_folders() {
    let world = World::new();
    let home = world.at("home");
    let original = files(&home);
    world.repository("first", None);
    success(world.run(TOY, "first", &["install"]));
    success(world.run(TOY, "first", &["machine", "set", "slots.heavy", "2"]));
    let answer = success(world.run(WF, "", &["remove", "--machine", "--yes", "--json"]));
    let shown: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(shown["removed"], true, "{shown}");
    assert_eq!(files(&home), original);
    success(world.run(WF, "", REMOVE));
    assert_eq!(files(&home), original);
}

#[test]
fn a_run_elsewhere_stops_removal_even_when_its_state_is_outside_that_repository() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", Some("elsewhere"));
    let path = world.at("elsewhere/state.db");
    let mut store = store::Store::open(&path, uuid::Uuid::nil()).unwrap();
    tracker::Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..tracker::Up::default()
            },
            "2030-01-02T03:04:05Z".parse().unwrap(),
        )
        .unwrap();
    drop(store);
    world.refuses("open run");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
fn a_session_server_elsewhere_stops_removal_until_that_process_ends() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", None);
    let path = world.at("other/.wf/session-servers/1-2.json");
    let mut process = os::Process::running(std::process::id()).unwrap();
    let record =
        |process| json!({"process": process, "ended_for_a_newer_build": false}).to_string();
    wrote(&path, &record(process));
    world.refuses("session server");
    process.started -= 1;
    wrote(&path, &record(process));
    success(world.run(TOY, "first", REMOVE));
}

#[test]
fn a_state_that_cannot_be_checked_is_not_assumed_idle() {
    let world = World::new();
    world.repository("first", None);
    world.repository("other", None);
    wrote(&world.at("other/.wf/state.db"), "unreadable");
    world.refuses("cannot check");
}

#[test]
fn machine_removal_leaves_repository_options_to_repository_removal() {
    let world = World::new();
    world.repository("first", None);
    for program in [WF, TOY] {
        for conflict in [&["--with-harness"][..], &["--discard", "mine"]] {
            let ran = world.run(program, "first", &[REMOVE, conflict].concat());
            assert!(!ran.status.success(), "{ran:?}");
        }
    }
    assert!(world.at("first/.wf/state.db").is_file());
}

#[test]
fn a_machine_setting_inside_a_listed_repository_cannot_be_removed_through_a_link() {
    let world = World::new();
    world.repository("first", None);
    let file = world.at("first/wf/machine.toml");
    wrote(&file, "mine");
    std::os::unix::fs::symlink(world.at("first"), world.at("home/.config")).unwrap();
    let ran = world.run(WF, "", REMOVE);
    assert!(!ran.status.success(), "{ran:?}");
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains("inside a listed repository"),
        "{ran:?}"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "mine");
    assert!(world.at("home/.local/state/wf/factories").exists());
}
