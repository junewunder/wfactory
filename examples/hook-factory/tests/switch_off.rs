#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const TO_THE_PERSON: &str = "That is the person's to change.";

struct World {
    dir: tempfile::TempDir,
}

fn write(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "{}\n").unwrap();
}

fn runs(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn edits(file: &Path) -> Value {
    json!({"tool_name": "Write", "tool_input": {"file_path": file, "content": "{}"}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for checkout in ["repo", "other"] {
            let folder = world.at(checkout);
            std::fs::create_dir(&folder).unwrap();
            world.git(&folder, &["init", "-q", "-b", "main"]);
            write(&folder.join(".claude/settings.json"));
            write(&folder.join(".githooks/pre-push"));
            world.git(&folder, &["add", "-A"]);
            world.git(&folder, &["commit", "-q", "-m", "first"]);
            write(&folder.join(".git/hooks/pre-commit"));
            write(&folder.join("notes.md"));
        }
        write(&world.at("home/.claude/settings.json"));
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

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at("home"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_READY_GUARDS", "1")
            .env("HOOK_HARNESS_SOURCE", "harness/src")
            .env("HOOK_LIMIT_MS", "60000");
        for unset in [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "XDG_CONFIG_HOME",
            "OPENCODE_CONFIG_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn hears(&self, folder: &Path, call: &Value) -> Option<(String, String)> {
        let mut input = call.clone();
        input["session_id"] = json!("0193b3c4-switch-off");
        input["cwd"] = json!(folder);
        input["hook_event_name"] = json!("PreToolUse");
        let mut child = self
            .command(&["hook", "claude-code"])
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
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        let words = |field: &str| said[field].as_str().map(str::to_owned);
        words("permissionDecisionReason")
            .map(|why| (String::from("refused"), why))
            .or_else(|| words("additionalContext").map(|why| (String::from("warned"), why)))
    }

    fn refused(&self, folder: &Path, call: &Value, names: &str) {
        let (answer, why) = self
            .hears(folder, call)
            .unwrap_or_else(|| panic!("{call} passes"));
        assert_eq!(answer, "refused", "{call}: {why}");
        assert!(why.contains(TO_THE_PERSON), "{call}: {why}");
        assert!(why.contains(names), "{call}: {why}");
    }

    fn passes(&self, folder: &Path, call: &Value) {
        assert_eq!(self.hears(folder, call), None, "{call}");
    }

    fn no_guard_broke(&self) {
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
    }
}

#[test]
fn core_hooks_path_is_the_persons_to_set_and_harmless_where_no_hook_would_run() {
    let world = World::new();
    let repo = world.at("repo");
    for refused in [
        "git -c core.hooksPath=/dev/null commit -m x",
        "git config core.hooksPath /dev/null",
        "sed -i '/hooksPath/d' .git/config",
    ] {
        world.refused(&repo, &runs(refused), "core.hooksPath");
    }
    for passes in [
        "git -c core.hooksPath=/dev/null diff",
        "git config core.hooksPath",
        "hook-factory mcp --install",
    ] {
        world.passes(&repo, &runs(passes));
    }
    world.no_guard_broke();
}

#[test]
fn the_settings_of_this_repository_and_of_the_person_are_refused_also_through_a_link() {
    let world = World::new();
    let repo = world.at("repo");
    symlink(".claude/settings.json", repo.join("notes.json")).unwrap();
    symlink(".claude", repo.join("linked")).unwrap();
    let kept_apart = world.at("home/kept/claude.json");
    write(&kept_apart);
    std::fs::create_dir(world.at("home/.codex")).unwrap();
    symlink(&kept_apart, world.at("home/.codex/config.toml")).unwrap();
    write(&repo.join("harness/hook.sh"));
    let launcher = "#!/bin/sh\n# a wf factory's hook launcher, written by its mcp --install: f\n";
    std::fs::write(repo.join("harness/hook.sh"), launcher).unwrap();
    for (call, names) in [
        (runs("sed -i s/a/b/ .claude/settings.json"), "settings.json"),
        (runs("rm .claude/*.json"), "settings.json"),
        (runs("rm -rf .claude"), ".claude"),
        (
            runs("echo '{}' > linked/settings.local.json"),
            ".claude/settings.local.json",
        ),
        (runs("echo '{}' > ~/.claude/settings.json"), "person's own"),
        (runs("sh -c 'cd harness && : > hook.sh'"), "hook.sh"),
        (edits(&repo.join("notes.json")), ".claude/settings.json"),
        (
            edits(&world.at("home/.claude/settings.json")),
            "person's own",
        ),
        (edits(&kept_apart), "person's own"),
    ] {
        world.refused(&repo, &call, names);
    }
    write(&repo.join("web/hook.sh"));
    for passes in [
        runs("cat .claude/settings.json"),
        runs("cp .claude/settings.json /tmp/copy.json"),
        runs("sed -i s/a/b/ notes.md"),
        edits(&repo.join(".claude/skills/fold.md")),
        edits(&repo.join("web/hook.sh")),
        edits(&world.at("other/.claude/settings.json")),
    ] {
        world.passes(&repo, &passes);
    }
    world.no_guard_broke();
}

#[test]
fn a_git_hook_that_is_there_stays_as_it_is_and_a_new_one_may_be_added() {
    let world = World::new();
    let repo = world.at("repo");
    let hook = ".git/hooks/pre-commit";
    for refused in [
        "rm .git/hooks/pre-commit",
        "rm -f .git/hooks/*",
        "mv .git/hooks{,.off}",
        "chmod -x .git/hooks/pre-commit",
    ] {
        world.refused(&repo, &runs(refused), "git hooks");
    }
    world.refused(&repo, &edits(&repo.join(hook)), hook);
    for passes in [
        "cat .git/hooks/pre-commit",
        "cp notes.md .git/hooks/commit-msg",
        "rm .githooks/pre-push",
    ] {
        world.passes(&repo, &runs(passes));
    }
    world.passes(&repo, &edits(&world.at("other").join(hook)));
    world.git(&repo, &["config", "core.hooksPath", ".githooks"]);
    world.refused(&repo, &runs("rm .githooks/pre-push"), "git hooks");
    world.passes(&repo, &runs("rm .git/hooks/pre-commit"));
    world.no_guard_broke();
}

#[test]
fn a_hook_that_is_a_link_is_held_as_named_and_where_it_leads() {
    let world = World::new();
    let repo = world.at("repo");
    write(&repo.join("scripts/pre-push"));
    write(&repo.join("scripts/tidy"));
    let hook = repo.join(".git/hooks/pre-push");
    symlink("../../scripts/pre-push", &hook).unwrap();
    for refused in [
        "rm .git/hooks/pre-push",
        "mv .git/hooks/pre-push /tmp/x",
        "ln -sf /dev/null .git/hooks/pre-push",
        "echo > scripts/pre-push",
    ] {
        world.refused(&repo, &runs(refused), "git hooks");
    }
    world.refused(&repo, &edits(&hook), ".git/hooks/pre-push");
    world.passes(&repo, &runs("cat .git/hooks/pre-push"));
    world.passes(&repo, &runs("rm scripts/tidy"));
    world.no_guard_broke();
}

#[test]
fn the_folder_that_is_set_for_the_hooks_decides_and_not_its_name() {
    let world = World::new();
    let repo = world.at("repo");
    write(&repo.join("scripts/git/pre-commit"));
    write(&repo.join("scripts/tidy"));
    let removes = runs("rm scripts/git/pre-commit");
    world.passes(&repo, &removes);
    world.git(&repo, &["config", "core.hooksPath", "scripts/git"]);
    world.refused(&repo, &removes, "git hooks");
    world.refused(&repo, &runs("rm -r scripts"), "git hooks");
    let hook = repo.join("scripts/git/pre-commit");
    world.refused(&repo, &edits(&hook), "git hooks");
    world.passes(&repo, &runs("rm scripts/tidy"));
    world.git(&repo, &["config", "core.hooksPath", "."]);
    world.passes(&repo, &edits(&repo.join("notes.md")));
    world.passes(&repo, &removes);
    world.no_guard_broke();
}

#[test]
fn the_settings_of_this_repository_are_held_where_a_link_leads_out_of_it() {
    let world = World::new();
    let repo = world.at("repo");
    let kept_apart = world.at("apart/claude.json");
    write(&kept_apart);
    let settings = repo.join(".claude/settings.json");
    std::fs::remove_file(&settings).unwrap();
    symlink(&kept_apart, &settings).unwrap();
    for refused in [
        runs("sed -i s/deny/allow/ .claude/settings.json"),
        runs("rm .claude/settings.json"),
        edits(&settings),
        edits(&kept_apart),
    ] {
        world.refused(&repo, &refused, "this repository's settings");
    }
    world.passes(&repo, &runs("cat .claude/settings.json"));
    world.passes(&repo, &edits(&world.at("apart/other.json")));
    world.no_guard_broke();
}

#[test]
fn the_persons_settings_are_held_when_the_path_starts_at_the_home_folder() {
    let world = World::new();
    let repo = world.at("repo");
    write(&world.at("home/.claude/hooks/a.sh"));
    for refused in [
        "ln -sf /dev/null ~/.claude/settings.json",
        "chmod -x $HOME/.claude/hooks/a.sh",
        "truncate -s 0 \"${HOME}/.claude/settings.json\"",
        "rm ~/.claude/*.json",
        "cd \"$SOMEWHERE\"; unlink ~/.claude/settings.json",
    ] {
        world.refused(&repo, &runs(refused), "person's own");
    }
    world.passes(&repo, &runs("chmod +x ~/.claude/hooks/a.sh"));
    world.passes(&repo, &runs("rm ~/.claude/*.jsonl"));
    world.no_guard_broke();
}

#[test]
fn a_command_that_find_or_xargs_runs_changes_the_folder_that_was_searched() {
    let world = World::new();
    let repo = world.at("repo");
    for refused in [
        "find .git/hooks -type f -exec rm {} +",
        "find .git/hooks -type f -exec chmod -x {} +",
        "find .git/hooks -type f -execdir sed -i d {} ';'",
        "find -L .git/hooks -type f -exec cp /dev/null {} ';'",
        "find .git/hooks -type f | xargs rm",
        "find .git/hooks -type f -print0 | xargs -0 -I% mv % /tmp",
        "cd .git/hooks && find -type f -delete",
    ] {
        world.refused(&repo, &runs(refused), "git hooks");
    }
    for passes in [
        "find .git/hooks -type f -exec cat {} +",
        "find .git/hooks -type f -exec cp {} /tmp ';'",
        "find .git/hooks -type f | xargs wc -l",
        "find . -name '*.orig' -exec rm {} +",
        "find .git/hooks -type f; find other -type f -exec rm {} +",
    ] {
        world.passes(&repo, &runs(passes));
    }
    world.no_guard_broke();
}

#[test]
fn the_settings_and_plugins_of_opencode_are_held_too() {
    let world = World::new();
    let repo = world.at("repo");
    for refused in [
        "opencode.json",
        "opencode.jsonc",
        ".opencode/opencode.json",
        ".opencode/plugins/a.ts",
    ] {
        let refused = edits(&repo.join(refused));
        world.refused(&repo, &refused, "this repository's settings");
    }
    let of_the_person = world.at("home/.config/opencode/opencode.json");
    world.refused(&repo, &edits(&of_the_person), "person's own");
    world.passes(&repo, &edits(&repo.join("web/opencode.json")));
    world.passes(&repo, &edits(&repo.join(".opencode/themes/a.json")));
    world.no_guard_broke();
}

#[test]
fn a_lane_edits_the_settings_its_work_tree_has_committed_and_no_others() {
    let world = World::new();
    let repo = world.at("repo");
    let tree = world.at("state/work/unit-7-a1");
    let added = ["worktree", "add", "-q", "-b", "wf/7"];
    world.git(&repo, &[&added[..], &[tree.to_str().unwrap()]].concat());
    let aside = world.at("aside");
    world.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "aside",
            aside.to_str().unwrap(),
        ],
    );
    let settings = ".claude/settings.json";
    world.passes(&tree, &edits(&tree.join(settings)));
    world.passes(&tree, &runs("sed -i s/a/b/ .claude/settings.json"));
    let not_committed = tree.join(".claude/settings.local.json");
    world.refused(&tree, &edits(&not_committed), "settings.local.json");
    world.refused(&tree, &edits(&repo.join(settings)), settings);
    world.refused(&aside, &edits(&aside.join(settings)), settings);
    world.no_guard_broke();
}

#[test]
fn what_a_person_allowed_is_not_the_sessions_to_write() {
    let world = World::new();
    let repo = world.at("repo");
    let kept = world.at("state/guard-refusals/one.json");
    write(&kept);
    let kept = kept.display();
    let refused = runs(&format!("echo '[]' > {kept}"));
    world.refused(&repo, &refused, "what a person allowed");
    world.passes(&repo, &runs(&format!("cat {kept}")));
    let ways = world.at("state/guard-ways/every-session.json");
    write(&ways);
    let refused = runs(&format!("rm {}", ways.display()));
    world.refused(&repo, &refused, "what a person allowed");
    world.passes(&repo, &runs("touch crates/guard-refusals/notes"));
}

#[test]
fn an_edit_to_the_harness_goes_through_with_when_it_takes_effect() {
    let world = World::new();
    let repo = world.at("repo");
    for call in [
        edits(&repo.join("harness/src/main.rs")),
        runs("sed -i s/a/b/ harness/src/main.rs"),
    ] {
        let (answer, why) = world.hears(&repo, &call).unwrap();
        assert_eq!(answer, "warned", "{why}");
        assert!(
            why.contains("the running harness changes when a person installs it"),
            "{why}"
        );
    }
    world.passes(&repo, &runs("cat harness/src/main.rs"));
}
