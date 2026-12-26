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

    fn lists_in_b(&self, words: &str) -> PathBuf {
        let list = self.dir.path().join("a-list-of-mine-for-b");
        std::fs::write(&list, words).unwrap();
        let listed = ["config", "wf.keptOutWords", list.to_str().unwrap()];
        git(&self.dir.path().join("b"), &listed);
        list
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
        self.hears_beside("private-words", command)
    }

    fn hears_beside(&self, guards: &str, command: &str) -> Value {
        self.hears_with(&std::env::var("PATH").unwrap(), guards, command)
    }

    fn hears_with(&self, path: &str, guards: &str, command: &str) -> Value {
        let input = json!({
            "session_id": "0193b3c4-words",
            "cwd": self.folder(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut hook = self
            .command(&["hook", "claude-code"])
            .env("HOOK_PACKS", format!("guards={guards}"))
            .env("PATH", path)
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
    world.lists_in_b("praline\n");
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

const BOTH: &str = "private-words+pushed-commits";

impl World {
    fn with_a_branch_named_by_each_list() -> World {
        let world = World::new();
        git(world.dir.path(), &["init", "-q", "-b", "main", "b"]);
        for (folder, word) in [("a", WORD), ("b", "praline")] {
            let folder = world.dir.path().join(folder);
            for message in ["one", "two"] {
                git(&folder, &["commit", "-q", "--allow-empty", "-m", message]);
            }
            git(&folder, &["branch", word]);
        }
        world
    }

    fn git_runs(&self) -> Vec<Value> {
        let log = self.prints(&["log", "--json"]);
        let log: Vec<Value> = serde_json::from_str(&log).unwrap();
        log.into_iter()
            .filter(|event| event["name"] == "git.run")
            .map(|event| event["fields"].clone())
            .collect()
    }
}

#[test]
fn a_listed_word_is_hidden_in_what_guards_ask_git_about_a_call_that_sends_nothing() {
    for (command, word) in [
        ("git reset --hard marzipan~1", WORD),
        ("git -C ../b reset --hard praline~1", "praline"),
    ] {
        let world = World::with_a_branch_named_by_each_list();
        world.lists_in_b("praline\n");
        world.hears_beside(BOTH, command);
        let runs = world.git_runs();
        assert!(
            runs.iter()
                .any(|run| run["args"].as_str().unwrap().contains("(hidden)")),
            "{command}: {runs:#?}"
        );
        let log = world.prints(&["log", "--json"]);
        assert!(!log.contains(word), "{command}: {log}");
        shows_neither_the_list_nor_its_words(&log);
    }
}

#[test]
fn what_guards_ask_git_is_left_out_of_the_log_where_a_list_cannot_be_read() {
    let world = World::with_a_branch_named_by_each_list();
    std::fs::remove_file(world.lists_in_b("praline\n")).unwrap();
    world.hears_beside(BOTH, "git -C ../b reset --hard praline~1");
    let runs = world.git_runs();
    assert!(!runs.is_empty());
    for run in &runs {
        let args = run["args"].as_str().unwrap();
        assert!(args.starts_with("(left out: "), "{run}");
    }
    let log = world.prints(&["log", "--json"]);
    assert!(!log.contains("praline"), "{log}");
}

impl World {
    fn path_with_a_git_that(&self, does: &str) -> String {
        let path = std::env::var("PATH").unwrap();
        let real = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let in_front = self.dir.path().join("in-front");
        std::fs::create_dir(&in_front).unwrap();
        let script = format!("#!/bin/sh\n{does}\nexec {} \"$@\"\n", real.display());
        os::write_program(in_front.join("git"), script).unwrap();
        format!("{}:{path}", in_front.display())
    }

    fn events(&self, name: &str) -> Vec<Value> {
        let log: Vec<Value> = serde_json::from_str(&self.prints(&["log", "--json"])).unwrap();
        log.into_iter()
            .filter(|event| event["name"] == name)
            .map(|event| event["fields"].clone())
            .collect()
    }
}

#[test]
fn a_call_is_left_out_of_the_log_and_the_reason_told_where_git_cannot_say_whether_a_list_is_named()
{
    for (does, reason) in [
        ("echo 'fatal: out of memory' >&2; exit 128", "out of memory"),
        ("exec sleep 60", "no answer within"),
    ] {
        let world = World::with_a_branch_named_by_each_list();
        let path = world.path_with_a_git_that(&format!(
            "for word; do case \"$word\" in\nwf.keptOutWords) {does};;\n*marzipan*) echo \"fatal: no room for '$word'\" >&2; exit 128;;\nesac; done"
        ));
        world.hears_with(&path, BOTH, "git reset --hard marzipan~1");
        let runs = world.git_runs();
        assert!(!runs.is_empty());
        for field in runs.iter().flat_map(|run| [&run["args"], &run["dir"]]) {
            assert!(
                field.as_str().unwrap().starts_with("(left out: "),
                "{runs:#?}"
            );
        }
        let broke = world.events("guard.broke");
        assert!(
            broke
                .iter()
                .any(|broke| broke["why"].as_str().unwrap().contains("no room for")),
            "{broke:#?}"
        );
        let told = world.events("kept_out.setting_not_read");
        assert_eq!(told.len(), 1, "{told:#?}");
        assert_eq!(told[0]["setting"], "wf.keptOutWords");
        let error = told[0]["error"].as_str().unwrap();
        assert!(error.contains(reason), "{error}");

        let said = world.hears_with(&path, BOTH, "hook-factory guards allow marzipan");
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        let fired = world.events("guard.fired");
        assert!(!fired.is_empty());
        for fired in &fired {
            let call = fired["call"].as_str().unwrap();
            assert!(call.starts_with("(left out: "), "{fired}");
        }
        shows_neither_the_list_nor_its_words(&world.prints(&["log", "--json"]));
        let kept = std::fs::read_dir(world.dir.path().join("state/guard-refusals")).unwrap();
        let kept: Vec<_> = kept.map(|file| file.unwrap().path()).collect();
        assert!(!kept.is_empty());
        for file in kept {
            let text = std::fs::read_to_string(file).unwrap();
            shows_neither_the_list_nor_its_words(&text);
        }
    }
}

#[test]
fn a_list_whose_path_git_cannot_expand_is_only_counted_and_leaves_calls_out_of_the_log() {
    let world = World::with_a_branch_named_by_each_list();
    let path = "~nosuchuser/names-of-clients";
    git(&world.folder(), &["config", "wf.keptOutWords", path]);
    world.hears_beside(BOTH, "git reset --hard marzipan~1");
    let runs = world.git_runs();
    assert!(!runs.is_empty());
    for run in &runs {
        let args = run["args"].as_str().unwrap();
        assert!(args.starts_with("(left out: "), "{run}");
    }
    let warned = world.hears("git commit --allow-empty -m x").to_string();
    assert!(warned.contains("1 of the lists named by"), "{warned}");
    let shown = world.prints(&["guards", "list"]);
    assert!(shown.contains("Lists that cannot be read: 1."), "{shown}");
    let log = world.prints(&["log", "--json"]);
    for text in [&warned, &shown, &log] {
        for kept in ["nosuchuser", "names-of-clients"] {
            assert!(!text.contains(kept), "{kept} is in {text}");
        }
    }
    shows_neither_the_list_nor_its_words(&log);
}
