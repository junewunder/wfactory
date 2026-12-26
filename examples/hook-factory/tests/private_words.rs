#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const WORD: &str = "marzipan";
const LIST: &str = "a-list-of-mine";

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) {
    let done = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        git(world.dir.path(), &["init", "-q", "-b", "main", "a"]);
        let list = world.dir.path().join(LIST);
        std::fs::write(&list, format!("{WORD}\n/nougat-[0-9]+/\n")).unwrap();
        let list = list.to_str().unwrap();
        git(&world.folder(), &["config", "wf.keptOutWords", list]);
        world
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("a")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.folder())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("WF_GITHUB_FILE", self.dir.path().join("github.json"))
            .env("HOOK_PACKS", "guards=private-words")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn hears(&self, command: &str) -> Value {
        let input = json!({
            "session_id": "0193b3c4-words",
            "cwd": self.folder(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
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
        let said: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        said["hookSpecificOutput"].clone()
    }

    fn prints(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn shows_neither_the_list_nor_its_words(text: &str) {
    for kept in [WORD, "nougat", LIST] {
        assert!(!text.contains(kept), "{kept} is in {text}");
    }
}

#[test]
fn a_listed_word_is_named_to_the_session_and_only_counted_in_the_log_and_the_list() {
    let world = World::new();
    git(&world.folder(), &["switch", "-q", "-c", WORD]);
    for command in [
        "git commit --allow-empty -m x",
        "gh issue create -t a -b 'on nougat-7'",
        "git push ../b HEAD:marzipan",
    ] {
        let said = world.hears(command);
        assert_eq!(said["permissionDecision"], "deny", "{command}: {said}");
        let reason = said["permissionDecisionReason"].as_str().unwrap();
        let word = if command.contains("gh") {
            "nougat-7"
        } else {
            WORD
        };
        assert!(
            reason.contains(&format!("listed word \"{word}\"")),
            "{reason}"
        );
    }
    let log = world.prints(&["log", "--json"]);
    assert_eq!(log.matches("\"guard.fired\"").count(), 3, "{log}");
    assert!(log.contains("\"listed_words\":2"), "{log}");
    assert!(!log.contains("guard.broke"), "{log}");
    shows_neither_the_list_nor_its_words(&log);
    let kept = world.dir.path().join("state/guard-refusals");
    let mut read = 0;
    for file in std::fs::read_dir(kept).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        shows_neither_the_list_nor_its_words(&text);
        read += 1;
    }
    assert!(read > 0);
    let shown = world.prints(&["guards", "list"]);
    assert!(shown.contains("public places: 2."), "{shown}");
    shows_neither_the_list_nor_its_words(&shown);
    let shown: Value = serde_json::from_str(&world.prints(&["guards", "list", "--json"])).unwrap();
    assert_eq!(shown["listed_words"], 2);
    shows_neither_the_list_nor_its_words(&shown.to_string());
}

#[test]
fn a_listed_word_in_the_path_of_a_script_or_listed_in_another_repository_is_hidden_in_the_log() {
    let world = World::new();
    let scripts = world.folder().join(WORD);
    std::fs::create_dir(&scripts).unwrap();
    git(&world.folder(), &["switch", "-q", "-c", WORD]);
    std::fs::write(
        scripts.join("send.sh"),
        "git push ../b HEAD:refs/heads/marzipan\n",
    )
    .unwrap();
    let said = world.hears("bash marzipan/send.sh");
    assert_eq!(said["permissionDecision"], "deny", "{said}");
    std::fs::write(scripts.join("binary.sh"), [0, 1, 0]).unwrap();
    world.hears("bash marzipan/binary.sh");
    git(world.dir.path(), &["init", "-q", "-b", "praline", "b"]);
    let list = world.dir.path().join("a-list-of-mine-for-b");
    std::fs::write(&list, "praline\n").unwrap();
    let listed = ["config", "wf.keptOutWords", list.to_str().unwrap()];
    git(&world.dir.path().join("b"), &listed);
    for command in [
        "git -C ../b commit --allow-empty -m x",
        "cd ../b && git push ../a praline",
    ] {
        let said = world.hears(command);
        assert_eq!(said["permissionDecision"], "deny", "{command}: {said}");
    }
    let log = world.prints(&["log", "--json"]);
    assert!(log.contains("\"script\":\"(hidden)/send.sh:1\""), "{log}");
    assert!(
        log.contains("/(hidden)/binary.sh\",\"why\":\"binary\""),
        "{log}"
    );
    assert!(!log.contains("guard.broke"), "{log}");
    assert!(!log.contains("praline"), "{log}");
    shows_neither_the_list_nor_its_words(&log);
}
