#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const ASKS_THE_PERSON: &str = "Ask the person for their word first";

struct World {
    dir: tempfile::TempDir,
}

fn runs(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn edits(file: &Path) -> Value {
    json!({"tool_name": "Write", "tool_input": {"file_path": file, "content": "x"}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.at("home")).unwrap();
        std::fs::create_dir(world.at("repo")).unwrap();
        let made = command_in_world("git", world.dir.path())
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.at("repo"))
            .status()
            .unwrap();
        assert!(made.success());
        for file in ["home/.zshrc", "repo/.zshrc"] {
            std::fs::write(world.at(file), "a=1\n").unwrap();
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at("home"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_PACKS", "guards=persons-settings")
            .env("HOOK_LIMIT_MS", "60000");
        for unset in [
            "XDG_CONFIG_HOME",
            "ZDOTDIR",
            "GIT_CONFIG_GLOBAL",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn refusal(&self, call: &Value) -> Option<String> {
        let mut input = call.clone();
        input["session_id"] = json!("0193b3c4-persons-settings");
        input["cwd"] = json!(self.at("repo"));
        input["hook_event_name"] = json!("PreToolUse");
        let mut hook = self
            .command(&["hook", "claude-code"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{call}: {said}");
        let why = said["permissionDecisionReason"].as_str().unwrap();
        Some(why.to_owned())
    }
}

#[test]
fn a_change_to_the_persons_own_settings_waits_for_their_word() {
    let world = World::new();
    symlink(world.at("home/.zshrc"), world.at("repo/linked")).unwrap();
    let zshrc = world.at("home/.zshrc").display().to_string();
    for (call, names) in [
        (runs("echo x >> ~/.zshrc"), zshrc.as_str()),
        (runs("echo x >> linked"), &zshrc),
        (edits(&world.at("repo/linked")), &zshrc),
        (
            runs("python3 -c \"open('/etc/hosts','a').write('x')\""),
            "/etc/hosts",
        ),
        (runs("ln -sf /tmp/.zshrc ~/"), &zshrc),
        (runs("ln -sfn /tmp/fish ~/.config/fish"), ".config/fish"),
        (runs("rm -rf ~/.config/fish"), ".config/fish"),
        (
            runs("git config --global a.b '-p x'"),
            "Use git config --local",
        ),
        (runs("git config --global a.b c"), "Use git config --local"),
        (runs("systemctl --user enable a.timer"), "systemctl"),
        (runs("crontab jobs.txt"), "crontab"),
        (runs("defaults write com.example.a b c"), "defaults"),
        (runs("gsettings set org.example.a b c"), "gsettings"),
    ] {
        let why = world
            .refusal(&call)
            .unwrap_or_else(|| panic!("{call} passes"));
        assert!(why.contains(names), "{call}: {why}");
        assert!(why.contains(ASKS_THE_PERSON), "{call}: {why}");
    }
    for passes in [
        runs("cat ~/.zshrc"),
        runs("git config user.name x"),
        runs("git config --global --get user.name"),
        runs("HOME=/tmp/h git config --global a.b c"),
        runs("echo x >> .zshrc"),
        edits(&world.at("repo/.zshrc")),
        runs("echo x > ~/.cache/a"),
        runs("echo x > ~/.config/fish/functions/a.fish"),
        runs("export HOME=/tmp; cd; echo x >> .zshrc"),
        runs("export HOME=/tmp/h; echo x >> ~/\".zshrc\""),
    ] {
        assert_eq!(world.refusal(&passes), None, "{passes}");
    }
    let log = world
        .command(&["log", "--json", "--limit", "10000"])
        .output()
        .unwrap();
    let log = String::from_utf8(log.stdout).unwrap();
    assert!(!log.contains("guard.broke"), "{log}");
}
