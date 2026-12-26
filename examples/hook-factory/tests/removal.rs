#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.at("home/notes")).unwrap();
        for name in ["repo", "b"] {
            let remote = world.at(&format!("remotes/{name}.git"));
            std::fs::create_dir_all(&remote).unwrap();
            world.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
            let folder = world.at(&format!("trees/{name}"));
            std::fs::create_dir_all(&folder).unwrap();
            world.git(&folder, &["init", "-q", "-b", "main"]);
            world.git(
                &folder,
                &["remote", "add", "origin", remote.to_str().unwrap()],
            );
            world.commit(&folder, "first");
            world.git(&folder, &["push", "-q", "origin", "main"]);
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn git(&self, folder: &Path, args: &[&str]) {
        let made = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .env("HOME", self.at("home"))
            .current_dir(folder)
            .status()
            .unwrap();
        assert!(made.success(), "{args:?}");
    }

    fn commit(&self, folder: &Path, title: &str) {
        std::fs::write(folder.join(title), title).unwrap();
        self.git(folder, &["add", "-A"]);
        self.git(folder, &["commit", "-q", "-m", title]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("trees/repo"))
            .env("HOME", self.at("home"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_PACKS", "one=removal")
            .env("HOOK_LIMIT_MS", "60000")
            .env("SET_OUTSIDE", self.at("scratch"));
        for unset in ["S", "XDG_CONFIG_HOME", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(unset);
        }
        command
    }

    fn refusal(&self, command: &str) -> Option<String> {
        self.refusal_with(command, &[])
    }

    fn refusal_with(&self, command: &str, settings: &[(&str, &str)]) -> Option<String> {
        let input = json!({
            "session_id": "0193b3c4-removal",
            "cwd": self.at("trees/repo"),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut child = self
            .command(&["hook", "claude-code"])
            .envs(settings.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{command}: {log}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(said["permissionDecisionReason"].as_str()?.to_owned())
    }

    fn refused(&self, command: &str, names: &[&str]) {
        let why = self
            .refusal(command)
            .unwrap_or_else(|| panic!("{command} passes"));
        for name in names {
            assert!(why.contains(name), "{command}: {name}: {why}");
        }
    }

    fn path_with_a_slow_status_in(&self, slow: &Path) -> String {
        let path = std::env::var("PATH").unwrap();
        let git = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let bin = self.at("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$PWD $*\" in \"{} \"*\" status \"*) exec sleep 20;; esac\nexec {} \"$@\"\n",
            slow.display(),
            git.display()
        );
        os::write_program(bin.join("git"), script).unwrap();
        format!("{}:{path}", bin.display())
    }

    fn passes(&self, command: &str) {
        assert_eq!(self.refusal(command), None, "{command}");
    }
}

#[test]
fn a_path_that_begins_with_a_variable_of_an_earlier_call_is_refused() {
    let world = World::new();
    world.refused(
        "rm -rf $S/x",
        &["$S is set neither", "becomes /x", "${S:?}"],
    );
    for refused in [
        "rm -rf ${S%/}/x",
        "rm -rf ${S:-}/x",
        "ls | xargs -I{} rm -rf $S/{}",
    ] {
        world.refused(refused, &["$S is set neither", "becomes /"]);
    }
    let home = world.at("home").display().to_string();
    world.refused(
        "cd $S && rm -rf *",
        &["$S is set neither", "the home folder", &home, "notes"],
    );
    for passes in [
        "S=/tmp/a; rm -rf $S/x",
        "rm -rf ${S:-build}/x",
        "rm -rf $SET_OUTSIDE/x",
        "rm -rf \"${S:?}/x\"",
        "rm -rf \"$(mktemp -d)\"",
    ] {
        world.passes(passes);
    }
}

#[test]
fn the_home_folder_and_the_checkout_and_all_above_them_are_refused() {
    let world = World::new();
    std::fs::create_dir_all(world.at("trees/repo/target/a")).unwrap();
    std::fs::create_dir_all(world.at("trees/repo/node_modules")).unwrap();
    let home = world.at("home").display().to_string();
    for (command, names) in [
        ("rm -rf /", vec!["/ is the root"]),
        ("rm -rf ~", vec![home.as_str(), "the home folder", "notes"]),
        ("rm -rf ~/*", vec!["the home folder"]),
        ("rm -rf $HOME/$S", vec!["the home folder"]),
        ("rm -rf ../../home/", vec!["the home folder"]),
        ("rm -rf .", vec!["the checkout of this session", "first"]),
        ("rm -rf .[!.]*", vec!["git folder"]),
        ("rm -rf .git", vec!["git folder"]),
        ("cd target && rm -rf ../..", vec!["a folder above"]),
        ("cd $HOME && rm -rf *", vec!["the home folder", "notes"]),
        ("cd \"$HOME\" && rm -rf .", vec!["the home folder"]),
        ("rm -rf {target,../../home}", vec!["the home folder"]),
        (
            "find . -not -path './.git/*' -delete",
            vec!["the checkout of this session"],
        ),
        (
            "find ~ -mindepth 1 ! -name keep -delete",
            vec!["the home folder"],
        ),
        (
            "find . -type f -delete",
            vec!["the checkout of this session"],
        ),
        (
            "rsync -a --delete target/ .",
            vec!["the checkout of this session"],
        ),
    ] {
        world.refused(command, &names);
    }
    for passes in [
        "rm -rf target node_modules",
        "rm -rf target/* ./node_modules/",
        "cd target && rm -rf *",
        "cd $HOME && rm -rf notes",
        "rm -rf ~/notes",
        "find . -name '*.orig' -delete",
        "rsync -a --delete .git/ target/",
    ] {
        world.passes(passes);
    }
}

#[test]
fn a_variable_in_cd_is_resolved_from_the_folder_before_it() {
    let world = World::new();
    let b = world.at("trees/b");
    let place = b.display().to_string();
    let through_parent = ["cd \"$PWD/..\" && rm -rf b", "cd ${S:-..} && rm -rf b"];
    for command in through_parent {
        world.passes(command);
    }
    std::fs::write(b.join("draft"), "a").unwrap();
    for command in through_parent {
        world.refused(command, &[&place, "uncommitted files (draft)"]);
    }
    world.refused("cd \"$PWD\" && rm -rf *", &["the checkout of this session"]);
    std::fs::create_dir(world.at("trees/repo/target")).unwrap();
    world.passes("cd target && cd \"$PWD\" && rm -rf *");
    world.refused(
        "cd target && cd ${S:-..} && rm -rf *",
        &["the checkout of this session"],
    );
}

#[test]
fn another_repository_is_refused_only_while_it_holds_work_found_nowhere_else() {
    let world = World::new();
    let b = world.at("trees/b");
    for passes in ["rm -rf ../b", "rm -rf ../b/.git", "rm -rf ../b/*"] {
        world.passes(passes);
    }

    std::fs::write(b.join("draft"), "a").unwrap();
    let place = b.display().to_string();
    for refused in [
        "rm -rf ../b",
        "cd .. && rm -r b",
        "rm -rf ../[ab]",
        "rm -rf ../b/*",
        "find ../b -delete",
        "find ../b ! -name x -delete",
        "rm -rf {target,../b}",
        "rsync -a --delete ./ ../b",
    ] {
        world.refused(refused, &[&place, "uncommitted files (draft)"]);
    }
    world.passes("rsync -an --delete ./ ../b");
    world.git(&b, &["config", "status.showUntrackedFiles", "no"]);
    world.refused("rm -rf ../b", &["uncommitted files (draft)"]);
    std::fs::remove_file(b.join("draft")).unwrap();
    world.passes("rm -rf ../b");

    world.git(&b, &["checkout", "-q", "-b", "aside"]);
    world.commit(&b, "second");
    world.git(&b, &["checkout", "-q", "main"]);
    world.refused("rm -rf ../b", &["commits found on no remote", "second"]);
    world.git(&b, &["push", "-q", "origin", "aside"]);
    world.passes("rm -rf ../b");

    std::fs::write(b.join("first"), "changed").unwrap();
    world.git(&b, &["stash", "-q"]);
    world.refused("rm -rf ../b", &["commits found on no remote"]);
}

#[test]
fn a_repository_is_found_inside_a_folder_and_in_a_work_tree_of_this_one() {
    let world = World::new();
    let repo = world.at("trees/repo");
    let inside = world.at("scratch/deep/inside");
    std::fs::create_dir_all(&inside).unwrap();
    world.passes("rm -rf ../../scratch");
    world.git(&inside, &["init", "-q", "-b", "main"]);
    world.passes("rm -rf ../../scratch");
    world.commit(&inside, "only-here");
    world.refused(
        "rm -rf ../../scratch",
        &["scratch/deep/inside", "only-here"],
    );

    let tree = repo.join("kept/tree");
    let add = ["worktree", "add", "-q", "-b", "tree"];
    world.git(&repo, &[&add[..], &[tree.to_str().unwrap()]].concat());
    world.passes("rm -rf kept");
    std::fs::write(tree.join("draft"), "a").unwrap();
    world.refused("rm -rf kept", &["kept/tree", "draft"]);

    std::fs::create_dir_all(repo.join("no-repository/.git")).unwrap();
    std::fs::write(repo.join("no-repository/draft"), "a").unwrap();
    world.passes("rm -rf no-repository");
}

#[test]
fn a_link_to_a_folder_goes_alone_unless_a_slash_follows_it() {
    let world = World::new();
    let repo = world.at("trees/repo");
    std::fs::write(world.at("trees/b/draft"), "a").unwrap();
    symlink("../b", repo.join("link")).unwrap();
    symlink(world.at("home"), repo.join("homeward")).unwrap();
    world.passes("rm -rf link homeward");
    world.passes("find link -delete");
    world.refused("rm -rf link/", &["draft"]);
    world.refused("rm -rf homeward/*", &["the home folder"]);
    world.refused("rm -rf link/../b", &["draft"]);
}

#[test]
fn what_was_found_is_answered_although_git_is_slow_in_another_target() {
    let world = World::new();
    let b = world.at("trees/b");
    let slow = world.at("trees/slow");
    std::fs::write(b.join("draft"), "a").unwrap();
    std::fs::create_dir_all(&slow).unwrap();
    world.git(&slow, &["init", "-q"]);
    let path = world.path_with_a_slow_status_in(&slow);
    let settings = [("PATH", path.as_str()), ("HOOK_LIMIT_MS", "5000")];
    for (command, names) in [
        ("rm -rf ../slow ~", "the home folder"),
        ("rm -rf ../s* ../../hom?", "the home folder"),
        ("rm -rf ../slow $S/x", "becomes /x"),
        ("rm -rf ../b ../slow", "uncommitted files (draft)"),
    ] {
        let why = world.refusal_with(command, &settings);
        let why = why.unwrap_or_else(|| panic!("{command} passes"));
        assert!(why.contains(names), "{command}: {why}");
    }
}
