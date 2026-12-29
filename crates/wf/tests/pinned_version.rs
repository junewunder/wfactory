#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;
use uuid::Uuid;

const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");
const THIS_WF: &str = env!("CARGO_BIN_EXE_wf-without-guides");
const OLDER: &str = "0.0.9";
const NEWER: &str = "9.9.9";
const MOVED_AT: &str = "0123456789abcdef0123456789abcdef01234567";
const NO_CHECKS: &str = "format = 1\n";

fn system() -> String {
    let os = match std::env::consts::OS {
        "macos" => "apple-darwin",
        _ => "unknown-linux-musl",
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

fn checksum(version: &str) -> String {
    let digit = version.bytes().fold(0, |sum, byte| (sum + byte) % 10);
    digit.to_string().repeat(64)
}

fn git(folder: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

fn stdout(ran: &Output) -> String {
    String::from_utf8(ran.stdout.clone()).unwrap()
}

fn stderr(ran: &Output) -> String {
    String::from_utf8(ran.stderr.clone()).unwrap()
}

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        World { _dir: dir, root }
    }

    fn repository(&self, name: &str) -> PathBuf {
        let top = self.root.join(name);
        std::fs::create_dir(&top).unwrap();
        git(&top, &["init", "-q", "-b", "main"]);
        git(&top, &["commit", "-q", "--allow-empty", "-m", "first"]);
        top
    }

    fn command(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(THIS_WF, &self.root);
        command
            .args(args)
            .current_dir(folder)
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .stdin(Stdio::null());
        for name in ["WF_STATE_DIR", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"]
            .iter()
            .chain(wf::SET_BY_AN_AGENT_APP)
        {
            command.env_remove(name);
        }
        command
    }

    fn wf(&self, folder: &Path, args: &[&str]) -> Output {
        self.command(folder, args).output().unwrap()
    }

    fn pin(&self, top: &Path, version: &str) {
        let sums = self.root.join("SHA256SUMS");
        let archive = format!("wf-{version}-{}.tar.gz", system());
        std::fs::write(&sums, format!("{}  {archive}\n", checksum(version))).unwrap();
        let written = self.wf(top, &["write-launcher", sums.to_str().unwrap()]);
        assert!(written.status.success(), "{written:?}");
    }

    fn cached(&self, version: &str) -> PathBuf {
        let packed_as = format!("wf-{version}-{}-{}", system(), checksum(version));
        let folder = self.root.join("cache/wf").join(packed_as);
        std::fs::create_dir_all(&folder).unwrap();
        folder.join("wf")
    }

    fn cache_script(&self, version: &str, script: &str) {
        let program = self.cached(version);
        let _ = std::fs::remove_file(&program);
        os::write_program(program, format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    fn cache_one_that_says_its_version(&self, version: &str) {
        self.cache_script(version, &format!("echo \"wf {version} got $*\""));
    }

    fn cache_this_wf(&self) {
        let copied = Command::new("cp")
            .arg(THIS_WF)
            .arg(self.cached(THIS_VERSION))
            .status()
            .unwrap();
        assert!(copied.success());
    }

    fn instructions(&self, folder: &Path) -> String {
        let mut server = self
            .command(folder, &["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}});
        writeln!(server.stdin.take().unwrap(), "{asked}").unwrap();
        let ran = server.wait_with_output().unwrap();
        let first = stdout(&ran).lines().next().map(str::to_owned);
        let first = first.unwrap_or_else(|| panic!("no server: {ran:?}"));
        let answer: Value = serde_json::from_str(&first).unwrap();
        answer["result"]["instructions"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

struct TwoTrees {
    world: World,
    main: PathBuf,
    tree: PathBuf,
}

impl TwoTrees {
    fn where_the_tree_pins_an_older_one() -> TwoTrees {
        let world = World::new();
        let main = world.repository("main");
        let tree = world.root.join("tree");
        git(&main, &["worktree", "add", "-q", tree.to_str().unwrap()]);
        for top in [&main, &tree] {
            std::fs::write(top.join("wf.toml"), NO_CHECKS).unwrap();
        }
        std::fs::create_dir(main.join(".wf")).unwrap();
        store::create_as_of(
            &main.join(".wf/state.db"),
            Uuid::from_u128(7),
            store::newest_migration_but_one(),
        )
        .unwrap();
        world.pin(&main, THIS_VERSION);
        world.pin(&tree, OLDER);
        world.cache_this_wf();
        world.cache_one_that_says_its_version(OLDER);
        TwoTrees { world, main, tree }
    }

    fn move_the_state(&self) {
        let moved = self.world.wf(&self.main, &["job", "list"]);
        assert!(moved.status.success(), "{moved:?}");
        assert_eq!(stderr(&moved), "");
    }

    fn moved_by(&self, version: &str) {
        let state = rusqlite::Connection::open(self.main.join(".wf/state.db")).unwrap();
        let changed = state
            .execute(
                "UPDATE meta SET value = json_set(value, '$.version', ?1, '$.packed_as', NULL, '$.revision', ?3) WHERE key = ?2",
                [version, "schema_wf", MOVED_AT],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
}

#[test]
fn verify_and_harness_anything_work_without_starting_or_fetching_the_pinned_program() {
    let world = World::new();
    let top = world.repository("one");
    world.pin(&top, OLDER);
    std::fs::write(top.join("wf.toml"), "format = 1\n").unwrap();
    for cached in [false, true] {
        if cached {
            world.cache_script(OLDER, "touch ran");
        }
        for (command, field) in [("verify", "not_judged"), ("harness-anything", "skill")] {
            let ran = world.wf(&top, &["--json", command]);
            assert!(ran.status.success(), "{ran:?}");
            let answer: Value = serde_json::from_slice(&ran.stdout).unwrap();
            assert!(
                answer.get(field).is_some(),
                "answer {command} with this build: {answer}"
            );
        }
        assert!(!top.join("ran").exists());
        assert!(!top.join(".wf").exists());
    }
}

#[test]
fn two_repositories_each_get_the_version_they_pin_from_the_same_command() {
    let world = World::new();
    for (name, version) in [("one", OLDER), ("two", NEWER)] {
        let top = world.repository(name);
        world.pin(&top, version);
        world.cache_one_that_says_its_version(version);
        let below = top.join("below");
        std::fs::create_dir(&below).unwrap();
        for folder in [&top, &below] {
            let ran = world.wf(folder, &["status", "a  b"]);
            assert_eq!(stdout(&ran), format!("wf {version} got status a  b\n"));
            assert_eq!(stderr(&ran), "");
        }
    }
}

#[test]
fn a_worktree_with_an_older_pin_is_served_by_the_version_that_moved_the_state_and_told_once() {
    let trees = TwoTrees::where_the_tree_pins_an_older_one();
    let TwoTrees { world, tree, .. } = &trees;
    let before = world.wf(tree, &["job", "list"]);
    assert_eq!(stdout(&before), format!("wf {OLDER} got job list\n"));

    trees.move_the_state();
    let served = world.wf(tree, &["--json", "job", "list"]);
    assert_eq!(stdout(&served), "[]\n", "{served:?}");
    let told = format!("wf {THIS_VERSION} runs here and not the wf {OLDER} that wf.sh pins");
    assert_eq!(stderr(&served).matches(&told).count(), 1, "{served:?}");
    let instructions = world.instructions(tree);
    assert_eq!(instructions.matches(&told).count(), 1, "{instructions}");
    let of_main = world.instructions(&trees.main);
    assert!(!of_main.contains("that wf.sh pins"), "{of_main}");

    world.cache_script(THIS_VERSION, "echo from the cache");
    assert_eq!(
        stdout(&world.wf(tree, &["job", "list"])),
        "from the cache\n"
    );
}

#[test]
fn a_repository_without_a_launcher_of_wfs_is_served_by_the_wf_that_was_started() {
    let world = World::new();
    let top = world.repository("repo");
    for launcher in [None, Some("#!/bin/sh\nversion=9.9.9\n")] {
        if let Some(text) = launcher {
            std::fs::write(top.join("wf.sh"), text).unwrap();
        }
        let ran = world.wf(&top, &["--json", "tracker", "add", "a lamp"]);
        assert!(ran.status.success(), "{ran:?}");
        assert_eq!(stderr(&ran), "");
    }
}

#[test]
fn a_pinned_version_that_is_not_here_is_named_with_the_command_that_fetches_it() {
    let world = World::new();
    let top = world.repository("repo");
    world.pin(&top, NEWER);
    let fetches = format!("`sh {}/wf.sh get`", top.display());
    let ran = world.wf(&top, &["status"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told = world.instructions(&top);
    for said in [stderr(&ran), told] {
        for part in [format!("pins wf {NEWER}"), fetches.clone()] {
            assert!(said.contains(&part), "{part}: {said}");
        }
    }
    let version = world.wf(&top, &["--version"]);
    assert!(version.status.success(), "{version:?}");
    assert!(stderr(&version).contains(&fetches), "{version:?}");
    std::fs::write(top.join("wf.toml"), NO_CHECKS).unwrap();
    let doctor = world.wf(&top, &["--json", "doctor"]);
    assert!(stdout(&doctor).contains("\"findings\""), "{doctor:?}");
    assert!(stderr(&doctor).contains(&fetches), "{doctor:?}");
    assert!(!top.join(".wf").exists());
    world.pin(&top, OLDER);
}

#[test]
fn a_newer_version_that_is_not_here_is_fetched_by_the_worktree_that_pins_it_or_installed() {
    let trees = TwoTrees::where_the_tree_pins_an_older_one();
    let TwoTrees { world, main, tree } = &trees;
    trees.move_the_state();
    trees.moved_by("9.9.9-words for a person");
    let ran = world.wf(tree, &["job", "list"]);
    assert_eq!(stdout(&ran), format!("wf {OLDER} got job list\n"));
    trees.moved_by(NEWER);
    let refused = || {
        let ran = world.wf(tree, &["job", "list"]);
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        assert!(stderr(&ran).contains(&format!("wf {NEWER} has moved")));
        stderr(&ran)
    };
    let said = refused();
    let install = store::install_wf(MOVED_AT);
    assert!(said.contains(&install), "{said}");
    world.pin(main, NEWER);
    let said = refused();
    let fetches = format!("`sh {}/wf.sh get`", main.display());
    assert!(said.contains(&fetches), "{said}");
    world.cache_one_that_says_its_version(NEWER);
    let ran = world.wf(tree, &["job", "list"]);
    assert_eq!(stdout(&ran), format!("wf {NEWER} got job list\n"));
}

#[test]
fn a_program_that_hands_back_in_the_same_process_does_not_loop() {
    let world = World::new();
    let top = world.repository("repo");
    world.pin(&top, OLDER);
    world.cache_script(
        OLDER,
        &format!("[ ! -e again ] || exit 9\n: >again\nexec '{THIS_WF}' \"$@\""),
    );
    let with_the_mark_of_another_process = world
        .command(&top, &["tracker", "list"])
        .env("WF_HANDED_OVER_IN_PROCESS", "1 1")
        .output()
        .unwrap();
    let again = top.join("again");
    assert!(again.exists(), "{with_the_mark_of_another_process:?}");

    std::fs::remove_file(&again).unwrap();
    let ran = world.wf(&top, &["--json", "tracker", "add", "a lamp"]);
    assert!(ran.status.success(), "{ran:?}");
    assert!(again.exists());
}

#[test]
fn machine_removal_is_answered_here_even_in_a_checkout_that_pins_another_program() {
    let world = World::new();
    let top = world.repository("one");
    world.pin(&top, OLDER);
    world.cache_one_that_says_its_version(OLDER);
    let home = world.root.join("home");
    std::fs::create_dir(&home).unwrap();
    let ran = world
        .command(&top, &["remove", "--machine", "--yes"])
        .env("HOME", &home)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("WF_GITHUB_FILE")
        .env_remove("WF_USAGE_FILE")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(stdout(&ran).contains("cached programs"), "{ran:?}");
    assert!(top.join("wf.sh").is_file());
    assert!(!world.cached(OLDER).exists());
}
