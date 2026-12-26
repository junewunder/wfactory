#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0a1b-one";
const SUMMARY: &str = "This session is being continued. The summary says zanzibar.";
const FEW_WORDS: &str = "few-words";
const BOTH_ON: &str = "1";

struct World {
    dir: tempfile::TempDir,
    second: std::cell::Cell<u32>,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            second: std::cell::Cell::new(0),
        };
        std::fs::create_dir(world.at("repo")).unwrap();
        std::fs::create_dir_all(world.at("config/projects/a-project")).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["commit", "-q", "--allow-empty", "-m", "before the session"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn now(&self) -> String {
        let second = self.second.get();
        format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60)
    }

    fn git(&self, args: &[&str]) {
        let done = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(args)
            .current_dir(self.at("repo"))
            .env("GIT_COMMITTER_DATE", self.now())
            .status();
        assert!(done.unwrap().success());
    }

    fn line(&self, kind: &str, fields: &Value) {
        self.second.set(self.second.get() + 1);
        let mut line = json!({
            "type": kind, "uuid": self.now(), "sessionId": SESSION, "timestamp": self.now(),
            "entrypoint": "cli", "cwd": self.at("repo"),
        });
        for (name, value) in fields.as_object().unwrap() {
            line[name] = value.clone();
        }
        let transcript = format!("config/projects/a-project/{SESSION}.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.at(&transcript))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn types(&self, text: &str) {
        self.line("user", &json!({"message": {"content": text}}));
    }

    fn types_while_the_agent_works(&self, text: &str) {
        let queued = json!({"type": "queued_command", "prompt": text, "commandMode": "prompt"});
        self.line("attachment", &json!({"attachment": queued}));
    }

    fn calls(&self, tool: &str, input: &Value, happens: impl FnOnce()) {
        let id = format!("call-{}", self.second.get());
        let call = json!({"type": "tool_use", "id": id, "name": tool, "input": input});
        self.line("assistant", &json!({"message": {"content": [call]}}));
        happens();
        let answer = json!({"type": "tool_result", "tool_use_id": id, "content": "done"});
        self.line(
            "user",
            &json!({
                "message": {"content": [answer]},
                "toolUseResult": {"stdout": "done", "interrupted": false},
            }),
        );
    }

    fn edits(&self, file: &str) {
        let path = self.at("repo").join(file);
        self.calls("Write", &json!({"file_path": path}), || {
            std::fs::write(&path, self.now()).unwrap();
        });
    }

    fn commits(&self, subject: &str) {
        self.commits_in(".", subject);
    }

    fn commits_in(&self, tree: &str, subject: &str) {
        self.calls("Bash", &json!({"command": "git commit"}), || {
            self.git(&["-C", tree, "add", "."]);
            self.git(&["-C", tree, "commit", "-q", "-m", subject]);
        });
    }

    fn checks(&self) {
        self.calls("Bash", &json!({"command": "cargo test"}), || {});
    }

    fn compacts(&self) {
        self.line("system", &json!({"subtype": "compact_boundary"}));
        self.line(
            "user",
            &json!({"isCompactSummary": true, "message": {"content": SUMMARY}}),
        );
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in ["HOOK_HANDLERS", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(unset);
        }
        command
    }

    fn hook(&self, about: &Value, env: &[(&str, &str)]) -> String {
        let mut input = json!({
            "session_id": SESSION, "cwd": self.at("repo"),
            "hook_event_name": "SessionStart", "source": "compact",
        });
        for (name, value) in about.as_object().unwrap() {
            input[name] = value.clone();
        }
        let mut child = self
            .command(&["hook", "claude-code"])
            .envs(env.iter().copied())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return String::new();
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let told = answer["hookSpecificOutput"]["additionalContext"].as_str();
        told.unwrap().to_owned()
    }

    fn told(&self) -> String {
        self.hook(&json!({}), &[("HOOK_AFTER_COMPACTION", BOTH_ON)])
    }
}

fn has(told: &str, line: &str) {
    assert!(
        told.lines().any(|found| found == line),
        "no {line:?} in:\n{told}"
    );
}

#[test]
fn a_compacted_session_gets_what_was_asked_and_its_files_commits_and_checks() {
    let world = World::new();
    world.types("Fold the map");
    world.edits("folded.rs");
    world.commits("Fold it");
    world.checks();
    world.edits("stapled.rs");
    world.types_while_the_agent_works("No, staple it\n  - twice\n  - and in blue");
    world.compacts();

    let told = world.told();
    for line in [
        "The person's newest message, whole:",
        "No, staple it",
        "  - twice",
        "  - and in blue",
        "Earlier messages, shortened (1)",
        "- Fold the map",
        "Changed files (2)",
        "- stapled.rs (uncommitted)",
        "- folded.rs",
        "Commits (1)",
        "- cargo test: passed, then 1 file changed",
    ] {
        has(&told, line);
    }
    assert!(told.contains(" Fold it"), "{told}");
    assert!(!told.contains("before the session"), "{told}");
    assert!(!told.contains("zanzibar"), "{told}");
}

#[test]
fn after_a_second_compaction_the_facts_are_current_and_the_first_messages_still_there() {
    let world = World::new();
    world.types("Fold the map");
    world.edits("folded.rs");
    world.compacts();
    has(&world.told(), "- folded.rs (uncommitted)");

    world.types("Now staple it");
    world.commits("Fold it");
    world.edits("stapled.rs");
    world.compacts();
    let told = world.told();
    for line in [
        "- Fold the map",
        "Now staple it",
        "- folded.rs",
        "- stapled.rs (uncommitted)",
    ] {
        has(&told, line);
    }
    assert!(!told.contains("zanzibar"), "{told}");
}

#[test]
fn a_file_committed_in_a_work_tree_inside_the_checkout_is_not_told_as_uncommitted() {
    const INNER: &str = ".claude/worktrees/x";
    let world = World::new();
    world.types("Fold the map");
    world.edits("creased.rs");
    world.git(&["worktree", "add", "-q", "-b", "x", INNER]);
    world.edits(&format!("{INNER}/folded.rs"));
    world.commits_in(INNER, "Fold it");
    world.edits(&format!("{INNER}/stapled.rs"));
    world.compacts();

    let told = world.told();
    for line in [
        "Changed files (3)",
        "- creased.rs (uncommitted)",
        "- .claude/worktrees/x/folded.rs",
        "- .claude/worktrees/x/stapled.rs (uncommitted)",
        "Commits (1)",
    ] {
        has(&told, line);
    }
}

#[test]
fn only_a_compacted_session_of_a_person_gets_the_facts_and_no_subagent() {
    let world = World::new();
    world.types("Fold the map");
    world.compacts();
    assert!(world.told().contains("Fold the map"));

    let on = ("HOOK_AFTER_COMPACTION", BOTH_ON);
    for about in [
        json!({"source": "startup"}),
        json!({"source": "resume"}),
        json!({"source": "clear"}),
        json!({"agent_id": "a-subagent"}),
        json!({"session_id": "another"}),
    ] {
        assert_eq!(world.hook(&about, &[on]), "", "{about}");
    }
    let in_a_lane = [
        on,
        ("WF_UNIT", "1"),
        ("WF_ATTEMPT", "1"),
        ("WF_EFFECT", "1"),
    ];
    assert_eq!(world.hook(&json!({}), &in_a_lane), "");
}

#[test]
fn a_session_that_changed_nothing_gets_only_the_messages() {
    let world = World::new();
    std::fs::write(world.at("repo").join("another.rs"), "of someone else").unwrap();
    world.types("Say what the map shows");
    world.checks();
    world.types("In fewer words");
    world.compacts();
    let told = world.told();
    let parts: Vec<&str> = told.split("\n\n").collect();
    let [_, newest, earlier, command] = parts[..] else {
        panic!("{told}");
    };
    assert_eq!(
        newest,
        "The person's newest message, whole:\nIn fewer words"
    );
    assert_eq!(
        earlier,
        "Earlier messages, shortened (1)\n- Say what the map shows"
    );
    assert!(command.starts_with("The whole recap: "), "{told}");
}

#[test]
fn what_does_not_fit_is_counted_and_the_command_named_prints_the_recap_as_it_is_now() {
    let world = World::new();
    for nth in 0..20 {
        world.types(&format!("{nth} is asked: {}", "fold it ".repeat(20)));
    }
    let written = world.command(&["sessions", "write", SESSION]).output();
    assert!(written.unwrap().status.success());
    for nth in 0..40 {
        world.edits(&format!("{nth}.rs"));
    }
    world.compacts();
    let told = world.hook(&json!({}), &[("HOOK_AFTER_COMPACTION", FEW_WORDS)]);
    let words = told.split_whitespace().count();
    assert!(words <= recaps::FEWEST_WORDS, "{words} words: {told}");
    let left_out = |heading: &str, all: usize| {
        let counted = told.lines().find(|line| line.starts_with(heading));
        let counted = counted.unwrap_or_else(|| panic!("no {heading}: {told}"));
        let start = format!("{heading} ({all}, ");
        let rest = counted.strip_prefix(&start);
        let rest = rest.unwrap_or_else(|| panic!("{told}"));
        rest.strip_suffix(" not shown)")
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let shown = told.matches(" (uncommitted)").count();
    assert_eq!(left_out("Changed files", 40), 40 - shown);
    assert!(left_out("Earlier messages, shortened", 19) > 0);

    let (_, command) = told.split_once("The whole recap: ").unwrap();
    let args: Vec<&str> = command.split(' ').skip(1).collect();
    let recap = world.command(&args).output().unwrap();
    assert!(recap.status.success(), "{recap:?}");
    let recap = String::from_utf8(recap.stdout).unwrap();
    has(&recap, "Changed files (40)");
}
