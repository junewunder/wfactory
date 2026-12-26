#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");
const BUILD: &str = "target/release/hook-factory";
const DATABASE: &str = ".wf/state.db";
const REFUSES: (&str, &str) = ("HOOK_REFUSES_UNCHECKED", "1");
const AS_AN_AGENT: (&str, &str) = ("CURSOR_AGENT", "1");
const BY_WF: (&str, &str) = ("WF_ITS_OWN_GIT", "1");
const TYPES_NEVER_CHECKED: &str = "- types, for src/a: the staged files as such were never checked: no pass or failure is on record for them.";
const COMMIT: [&str; 4] = ["commit", "-q", "-m", "x"];
const SET_BY_WHO_RUNS_THE_TESTS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "GIT_INDEX_FILE",
    "OPENCODE",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_ITS_OWN_GIT",
    "WF_REVIEW",
    "WF_STATE_DIR",
    "WF_SUBMIT",
    "WF_UNIT",
];

struct World {
    services: StandIn,
    dir: tempfile::TempDir,
}

#[track_caller]
fn went_on(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    said
}

#[track_caller]
fn refused(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "it went on: {said}");
    said
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World {
            services: StandIn::install(dir.path().join("services")).unwrap(),
            dir,
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(".gitignore", "/target\n.wf\n");
        world.put("examples/hook-factory/Cargo.toml", "");
        for file in ["src/a", "src/b", "docs/a", "notes"] {
            world.put(file, "first\n");
        }
        world.put("types.sh", "exit 0");
        world.put("pages.sh", "exit 1");
        world.git(&["add", "."]);
        world.git(&["commit", "-q", "-m", "first"]);
        let build = world.repo().join(BUILD);
        std::fs::create_dir_all(build.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(FACTORY, build).unwrap();
        let installs = world
            .command(FACTORY, &world.repo(), &[])
            .args(["guards", "install-git-hooks"])
            .output()
            .unwrap();
        went_on(&installs);
        world
    }

    fn with_a_state() -> World {
        let world = World::new();
        world.checks("pages");
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn command(&self, program: &str, folder: &Path, set: &[(&str, &str)]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        for name in SET_BY_WHO_RUNS_THE_TESTS {
            command.env_remove(name);
        }
        let usual = std::env::var_os("PATH").unwrap();
        let folders =
            std::iter::once(self.services.dir().to_path_buf()).chain(std::env::split_paths(&usual));
        command
            .current_dir(folder)
            .env("PATH", std::env::join_paths(folders).unwrap())
            .env(RUNTIME_DIR_ENV, self.services.runtime_dir())
            .env("HOME", self.at(""))
            .env("XDG_CACHE_HOME", self.at("cache"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("HOOK_LEFT_UNCHECKED", "1")
            .envs(set.iter().copied());
        command
    }

    fn git_in(&self, folder: &Path, args: &[&str], set: &[(&str, &str)]) -> Output {
        self.command("git", folder, set)
            .args(args)
            .output()
            .unwrap()
    }

    #[track_caller]
    fn git(&self, args: &[&str]) {
        went_on(&self.git_in(&self.repo(), args, &[]));
    }

    fn commits_as(&self, set: &[(&str, &str)]) -> Output {
        self.git_in(&self.repo(), &COMMIT, set)
    }

    fn checks(&self, check: &str) -> String {
        self.checks_in(&self.repo(), check)
    }

    fn checks_in(&self, folder: &Path, check: &str) -> String {
        let mut server = self
            .command(FACTORY, folder, &[])
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "run_check", "arguments": {"check": check}},
        });
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{call}").unwrap();
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        drop(stdin);
        server.wait().unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[track_caller]
    fn passes_types(&self) {
        let said = self.checks("types");
        assert!(said.contains("passed"), "{said}");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self
            .command(FACTORY, &self.repo(), &[])
            .args(["job", "sweep"])
            .output();
    }
}

#[test]
fn a_pass_on_the_work_trees_files_all_of_them_staged_commits_without_a_word() {
    let world = World::new();
    world.put("src/a", "second\n");
    world.put("src/new", "first\n");
    world.passes_types();
    world.git(&["add", "."]);
    assert_eq!(went_on(&world.commits_as(&[REFUSES])), "");

    world.put("src/a", "third\n");
    world.passes_types();
    let all = ["commit", "-q", "-a", "-m", "x"];
    let said = went_on(&world.git_in(&world.repo(), &all, &[REFUSES]));
    assert_eq!(said, "");

    world.put("notes", "no check covers this\n");
    world.git(&["add", "."]);
    assert_eq!(went_on(&world.commits_as(&[REFUSES])), "");
}

#[test]
fn with_one_of_two_edited_files_staged_the_pass_on_both_does_not_count() {
    let world = World::new();
    world.put("src/a", "second\n");
    world.put("src/b", "second\n");
    world.passes_types();
    world.git(&["add", "src/a"]);
    let said = refused(&world.commits_as(&[REFUSES, AS_AN_AGENT]));
    assert!(
        said.lines().any(|line| line == TYPES_NEVER_CHECKED),
        "{said}"
    );
    assert!(!said.contains("--no-verify"), "{said}");
    let said = refused(&world.commits_as(&[REFUSES]));
    assert!(said.contains("--no-verify"), "{said}");

    let said = went_on(&world.commits_as(&[]));
    assert!(said.contains("which goes on"), "{said}");
    assert!(
        said.lines().any(|line| line == TYPES_NEVER_CHECKED),
        "{said}"
    );

    world.put("src/a", "third\n");
    world.passes_types();
    let only_one = ["commit", "-q", "-m", "x", "src/a"];
    let said = went_on(&world.git_in(&world.repo(), &only_one, &[]));
    assert!(
        said.lines().any(|line| line == TYPES_NEVER_CHECKED),
        "{said}"
    );
}

#[test]
fn a_check_that_failed_on_the_staged_files_is_named_with_its_output() {
    let world = World::new();
    world.put("docs/a", "second\n");
    world.checks("pages");
    world.git(&["add", "."]);
    let said = went_on(&world.commits_as(&[]));
    assert!(
        said.contains("- pages, for docs/a: failed, as job "),
        "{said}"
    );
    assert!(!said.contains("- types"), "{said}");
}

#[test]
fn a_linked_work_tree_is_looked_up_by_its_own_index() {
    let world = World::with_a_state();
    let tree = world.at("tree");
    world.git(&["worktree", "add", "-q", "-b", "side", "../tree"]);
    world.put("src/b", "staged in the main checkout\n");
    world.git(&["add", "."]);
    std::fs::write(tree.join("src/a"), "second\n").unwrap();
    went_on(&world.git_in(&tree, &["add", "."], &[]));
    let said = refused(&world.git_in(&tree, &COMMIT, &[REFUSES]));
    assert!(
        said.lines().any(|line| line == TYPES_NEVER_CHECKED),
        "{said}"
    );
    world.checks_in(&tree, "types");
    assert_eq!(went_on(&world.git_in(&tree, &COMMIT, &[REFUSES])), "");
}

#[test]
fn commits_of_wf_and_those_in_a_units_work_tree_are_never_told_of() {
    let world = World::with_a_state();
    world.put("src/a", "second\n");
    world.git(&["add", "."]);
    refused(&world.commits_as(&[REFUSES]));
    assert_eq!(went_on(&world.commits_as(&[REFUSES, BY_WF])), "");

    let tree = world.repo().join(".wf/work/unit-1-a1");
    let tree_named = tree.to_str().unwrap();
    world.git(&["worktree", "add", "-q", "-b", "unit", tree_named]);
    for set in [&[REFUSES][..], &[REFUSES, BY_WF]] {
        std::fs::write(tree.join("src/a"), format!("by {set:?}\n")).unwrap();
        went_on(&world.git_in(&tree, &["add", "."], &[]));
        assert_eq!(went_on(&world.git_in(&tree, &COMMIT, set)), "");
    }
}

#[test]
fn a_state_that_cannot_be_opened_or_is_not_there_lets_the_commit_through_with_one_line() {
    let world = World::new();
    for (nth, says) in ["there is no factory state", "cannot open the state"]
        .into_iter()
        .enumerate()
    {
        world.put("src/a", &format!("{nth}\n"));
        world.git(&["add", "."]);
        let said = went_on(&world.commits_as(&[REFUSES]));
        assert_eq!(said.lines().count(), 1, "{said}");
        assert!(
            said.contains("which goes on") && said.contains(says),
            "{said}"
        );
        world.put(DATABASE, &"this is no database\n".repeat(500));
    }
}

#[test]
fn without_a_build_the_commit_goes_on_after_one_line_that_says_so() {
    let world = World::with_a_state();
    std::fs::remove_file(world.repo().join(BUILD)).unwrap();
    world.put("src/a", "second\n");
    world.git(&["add", "."]);
    let said = went_on(&world.commits_as(&[REFUSES]));
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.contains("with no look at its checks"), "{said}");
}

#[test]
fn the_first_commit_of_a_repository_is_looked_up_too() {
    let world = World::with_a_state();
    world.git(&["checkout", "-q", "--orphan", "fresh"]);
    let said = refused(&world.commits_as(&[REFUSES]));
    assert!(said.contains("- types, for src/a, src/b: "), "{said}");
}
