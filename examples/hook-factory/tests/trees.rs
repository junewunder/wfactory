#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use test_services::command_in_world;

const CHECK: &str = "grep -q main settings && grep -q main data/set";

struct World {
    dir: tempfile::TempDir,
}

fn said(ran: &Output) -> String {
    let [out, err] = [&ran.stdout, &ran.stderr].map(|bytes| String::from_utf8_lossy(bytes));
    format!("{out}{err}")
}

fn refused(ran: &Output, words: &[&str]) {
    let said = said(ran);
    assert_eq!(ran.status.code(), Some(1), "{said}");
    for word in words {
        assert!(said.contains(word), "{word} is not in: {said}");
    }
}

fn last_line(ran: &Output) -> PathBuf {
    assert!(ran.status.success(), "{ran:?}");
    let out = String::from_utf8(ran.stdout.clone()).unwrap();
    PathBuf::from(out.lines().last().unwrap())
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let main = world.main();
        std::fs::create_dir_all(main.join("data")).unwrap();
        std::fs::write(main.join(".gitignore"), "/settings\n/data\n").unwrap();
        std::fs::write(main.join("check.sh"), CHECK).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["add", "-A"]);
        world.git(&["commit", "-q", "-m", "first"]);
        std::fs::write(main.join("settings"), "main\n").unwrap();
        std::fs::write(main.join("data/set"), "main\n").unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn main(&self) -> PathBuf {
        self.at("shop")
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.main())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(dir)
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_PREPARES", "1")
            .stdin(Stdio::null());
        for name in ["WF_UNIT", "WF_REVIEW", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(name);
        }
        command
    }

    fn trees(&self, dir: &Path, args: &[&str]) -> Output {
        let args = [&["trees"], args].concat();
        self.command(dir, &args).output().unwrap()
    }

    fn check_passes_in(&self, tree: &Path) -> bool {
        let mut check = command_in_world("sh", self.dir.path());
        let ran = check.arg("check.sh").current_dir(tree).output().unwrap();
        ran.status.success()
    }

    fn assert_only_the_main_checkout_and(&self, branches: &[&str]) {
        let trees = self.git(&["worktree", "list", "--porcelain"]);
        assert_eq!(trees.matches("worktree ").count(), 1, "{trees}");
        let there = self.git(&["branch", "--format=%(refname:short)"]);
        assert_eq!(there.lines().collect::<Vec<_>>(), branches);
        let mut beside: Vec<_> = std::fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("shop"))
            .collect();
        beside.sort();
        assert_eq!(beside, ["shop"]);
    }
}

#[test]
fn a_check_that_needs_ignored_files_passes_in_a_tree_made_with_trees_new() {
    let world = World::new();
    let bare = world.at("bare");
    world.git(&["worktree", "add", "-q", bare.to_str().unwrap()]);
    assert!(!world.check_passes_in(&bare));

    let tree = last_line(&world.trees(&world.main(), &["new", "fix/till"]));
    assert_eq!(tree, world.at("shop-fix-till"));
    assert!(world.check_passes_in(&tree));
    let on = world.git(&["-C", tree.to_str().unwrap(), "branch", "--show-current"]);
    assert_eq!(on.trim(), "fix/till");

    let again = world.trees(&tree, &["prepare"]);
    assert!(said(&again).contains("prepared before"), "{again:?}");
}

#[test]
fn a_new_branch_starts_where_it_is_asked_in_or_from_the_commit_named_and_follows_none() {
    let world = World::new();
    let first = world.git(&["rev-parse", "HEAD"]);
    world.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    world.git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    let second = world.git(&["rev-parse", "HEAD"]);
    let main = world.main();
    let from = last_line(&world.trees(&main, &["new", "a", "--from", "origin/main"]));
    assert_eq!(world.git(&["rev-parse", "a"]), first);
    last_line(&world.trees(&main, &["new", "b"]));
    assert_eq!(world.git(&["rev-parse", "b"]), second);
    let made_in_a = last_line(&world.trees(&from, &["new", "c"]));
    assert_eq!(made_in_a, world.at("shop-c"));
    assert_eq!(world.git(&["rev-parse", "c"]), first);
    let follows = world.git(&["for-each-ref", "--format=%(upstream)", "refs/heads"]);
    assert_eq!(follows.trim(), "");
}

#[test]
fn a_tree_that_cannot_be_prepared_is_gone_again_with_the_branch_made_for_it() {
    let world = World::new();
    let main = world.main();
    world.git(&["branch", "kept"]);
    std::fs::remove_dir_all(main.join("data")).unwrap();
    for name in ["made", "kept"] {
        let ran = world.trees(&main, &["new", name]);
        refused(&ran, &["data is missing from the main checkout"]);
        world.assert_only_the_main_checkout_and(&["kept", "main"]);
    }
    assert!(main.join("settings").exists());

    let hook = main.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    os::write_program(&hook, "#!/bin/sh\necho no thanks >&2\nexit 1\n").unwrap();
    refused(&world.trees(&main, &["new", "made"]), &["no thanks"]);
    world.assert_only_the_main_checkout_and(&["kept", "main"]);
}

#[test]
fn a_branch_that_is_there_is_used_as_it_is_and_refused_where_a_tree_has_it() {
    let world = World::new();
    let main = world.main();
    let at = world.git(&["rev-parse", "HEAD"]);
    world.git(&["branch", "old"]);
    world.git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    refused(
        &world.trees(&main, &["new", "old", "--from", "main"]),
        &["leave --from out"],
    );
    let ran = world
        .command(&main, &["--json", "trees", "new", "old"])
        .output()
        .unwrap();
    let made: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(made["branch_is_new"], false);
    assert_eq!(made["commit"], at.trim());
    assert_eq!(made["prepared"], "now");
    let tree = made["work_tree"].as_str().unwrap();
    refused(&world.trees(&main, &["new", "old"]), &["old", tree]);
    refused(
        &world.trees(&main, &["new", "main"]),
        &[main.to_str().unwrap()],
    );
    assert!(world.check_passes_in(Path::new(tree)));
}

#[test]
fn a_name_a_commit_or_a_place_that_cannot_be_used_is_refused_and_nothing_is_made() {
    let world = World::new();
    let main = world.main();
    refused(
        &world.trees(&main, &["new", "a..b"]),
        &["name of a git branch"],
    );
    refused(
        &world.trees(&main, &["new", "a", "--from", "nowhere"]),
        &["nowhere", "names no commit"],
    );
    let around = world
        .command(&main, &["trees", "new", "a"])
        .env("WF_STATE_DIR", world.dir.path())
        .output()
        .unwrap();
    refused(&around, &["state directory"]);
    world.assert_only_the_main_checkout_and(&["main"]);

    let taken = world.at("shop-a");
    std::fs::write(&taken, "mine").unwrap();
    refused(
        &world.trees(&main, &["new", "a"]),
        &[taken.to_str().unwrap()],
    );
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "mine");
}

#[test]
fn trees_prepare_changes_nothing_the_second_time_and_is_refused_in_the_main_checkout() {
    let world = World::new();
    let main = world.main();
    let tree = world.at("by-an-app");
    world.git(&["worktree", "add", "-q", "--detach", tree.to_str().unwrap()]);
    refused(&world.trees(&main, &["prepare"]), &["the main checkout"]);

    std::fs::rename(main.join("data"), main.join("away")).unwrap();
    refused(&world.trees(&tree, &["prepare"]), &["data is missing"]);
    std::fs::rename(main.join("away"), main.join("data")).unwrap();
    let first = world.trees(&tree, &["prepare"]);
    assert!(said(&first).starts_with("Prepared"), "{first:?}");
    assert!(world.check_passes_in(&tree));

    std::fs::write(tree.join("settings"), "changed here\n").unwrap();
    let second = world.trees(&tree, &["prepare"]);
    assert!(second.status.success(), "{second:?}");
    assert!(said(&second).contains("nothing changed"), "{second:?}");
    let settings = std::fs::read_to_string(tree.join("settings")).unwrap();
    assert_eq!(settings, "changed here\n");
}
