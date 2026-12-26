#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";

struct World {
    dir: tempfile::TempDir,
}

fn sh(folder: &Path, script: &str) {
    let ran = command_in_world("sh", folder)
        .args(["-ec", script])
        .current_dir(folder)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.at("config/projects/a-project")).unwrap();
        std::fs::create_dir(world.at("repo")).unwrap();
        sh(
            &world.at("repo"),
            "git init -q -b main; for f in one two three; do echo first > $f; done; git add .; git commit -qm first; git init -q --bare ../origin.git; git remote add origin ../origin.git; git push -q origin main; git worktree add -q -b side ../linked",
        );
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, folder: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(folder))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, folder: &str, event: &str, fields: &Value) {
        let mut input =
            json!({"session_id": session, "cwd": self.at(folder), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self
            .command("repo", &["hook", "claude-code"])
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn starts(&self, session: &str, asked: &str) {
        let line = json!({
            "type": "user", "uuid": "u", "sessionId": session, "entrypoint": "cli",
            "timestamp": "2026-01-01T00:00:00Z", "cwd": self.at("repo"),
            "message": {"role": "user", "content": asked},
        });
        let transcript = format!("config/projects/a-project/{session}.jsonl");
        std::fs::write(self.at(&transcript), format!("{line}\n")).unwrap();
        self.hook(
            session,
            "repo",
            "SessionStart",
            &json!({"source": "startup"}),
        );
    }

    fn asks(&self, session: &str, folder: &str, event: &str, command: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}, "tool_response": {}});
        self.hook(session, folder, event, &call);
    }

    fn runs(&self, session: &str, folder: &str, script: &str) {
        self.asks(session, folder, "PreToolUse", script);
        sh(&self.at(folder), script);
        self.asks(session, folder, "PostToolUse", script);
    }

    fn ends(&self, session: &str) {
        self.hook(session, "repo", "SessionEnd", &json!({}));
    }

    fn told(&self, folder: &str, args: &[&str]) -> String {
        let args = [args, &["sessions", "left"]].concat();
        let output = self.command(folder, &args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn left(&self) -> Value {
        serde_json::from_str(&self.told("repo", &["--json"])).unwrap()
    }
}

fn sessions(left: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = left["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

fn of<'l>(left: &'l Value, session: &str) -> &'l Value {
    left["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == session)
        .unwrap_or_else(|| panic!("{session} is not in {left:#}"))
}

fn paths(part: &Value) -> Vec<&str> {
    part["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect()
}

fn holds_nothing(part: &Value) -> bool {
    ["uncommitted", "stashes", "commits"]
        .iter()
        .all(|kind| part[*kind] == json!([]))
}

#[test]
fn a_file_in_a_linked_tree_and_a_stash_in_the_main_checkout_are_one_entry_found_from_either() {
    let world = World::new();
    world.starts(ONE, "greet the reader");
    world.runs(ONE, "linked", "echo more >> one; echo new > new");
    world.runs(
        ONE,
        "repo",
        "echo x >> two; printf 'a\\nb\\nc\\n' > untracked; git stash push -q -u",
    );
    world.runs(
        ONE,
        "linked",
        "echo more >> three; git commit -qm 'On three' three",
    );
    world.ends(ONE);

    let left = world.left();
    assert_eq!(sessions(&left), [ONE], "{left:#}");
    let entry = of(&left, ONE);
    assert_eq!(entry["asked"]["first"], "greet the reader");
    assert!(entry["ended_at"].is_string(), "{entry:#}");
    let uncommitted = &entry["uncommitted"][0];
    assert_eq!(uncommitted["work_tree"], json!(world.at("linked")));
    assert_eq!(paths(uncommitted), ["new", "one"]);
    assert_eq!(uncommitted["lines"], 2);
    let stash = &entry["stashes"][0];
    assert_eq!(paths(stash), ["two", "untracked"]);
    assert_eq!(stash["lines"], 4);
    assert_eq!(stash["perhaps_its"], false);
    let commit = &entry["commits"][0];
    assert_eq!(
        (&commit["subject"], &commit["branch"]),
        (&json!("On three"), &json!("side"))
    );
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");

    let told = world.told("repo", &[]);
    assert_eq!(told, world.told("linked", &[]));
    for says in [
        "Session session-one (claude-code), ended ",
        "  Asked: greet the reader\n",
        "on side, last changed ",
        ": 2 lines in 2 files\n    new, 1 line\n    one, 1 line\n",
        "  stash@{0} \"WIP on main: ",
        ": 4 lines in 2 files\n    two, 1 line\n    untracked, 3 lines\n",
        "\"On three\" on no remote, on side, made ",
    ] {
        assert!(told.contains(says), "{says:?} is not in {told}");
    }
}

#[test]
fn a_file_changed_again_is_under_both_sessions_until_it_is_committed() {
    let world = World::new();
    world.starts(ONE, "first");
    world.runs(ONE, "repo", "echo one >> one; echo one >> two");
    world.ends(ONE);
    world.starts(TWO, "second");
    world.runs(TWO, "repo", "echo two >> one");

    let while_open = world.left();
    assert_eq!(sessions(&while_open), [ONE]);
    assert_eq!(while_open["open_sessions_left_out"], 1);
    let told = world.told("repo", &[]);
    assert!(
        told.contains("one, 2 lines, also changed since by session session-two"),
        "{told}"
    );
    assert!(
        told.ends_with("Left out: the work of 1 open session.\n"),
        "{told}"
    );

    world.ends(TWO);
    let told = world.told("repo", &[]);
    assert!(
        told.contains("also changed since by session session-two"),
        "{told}"
    );
    assert!(
        told.contains("also changed before by session session-one"),
        "{told}"
    );
    assert!(!told.contains("Left out"), "{told}");

    sh(&world.at("repo"), "echo hand >> two");
    let told = world.told("repo", &[]);
    assert!(
        told.contains("two, 2 lines, changed since by no session known"),
        "{told}"
    );

    std::thread::sleep(std::time::Duration::from_millis(1100));
    sh(
        &world.at("repo"),
        "git commit -qam all; git push -q origin main; echo hand >> one",
    );
    let left = world.left();
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    assert_eq!(paths(&left["session_not_known"]["uncommitted"][0]), ["one"]);
}

#[test]
fn work_from_before_the_notes_names_no_session_however_near_one_ran() {
    let world = World::new();
    sh(
        &world.at("repo"),
        "echo x >> two; git stash push -q; echo x >> one; git switch -qc old; echo x >> three; git commit -qm old three",
    );
    world.starts(ONE, "look around");
    world.runs(ONE, "repo", "true");
    world.ends(ONE);
    let left = world.left();
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    let unknown = &left["session_not_known"];
    assert_eq!(paths(&unknown["uncommitted"][0]), ["one"]);
    assert_eq!(unknown["uncommitted"][0]["branch"], "old");
    assert_eq!(unknown["stashes"][0]["branch"], "main");
    assert_eq!(unknown["commits"][0]["branch"], "old");
    for (kind, date) in [
        ("uncommitted", "last_changed_at"),
        ("stashes", "at"),
        ("commits", "at"),
    ] {
        assert!(unknown[kind][0][date].is_string(), "{unknown:#}");
    }
    let told = world.told("repo", &[]);
    assert!(told.starts_with("Session not known\n"), "{told}");
}

#[test]
fn a_popped_stash_and_what_is_now_in_the_default_branch_are_not_listed() {
    let world = World::new();
    world.starts(ONE, "tidy");
    world.runs(ONE, "repo", "echo x >> two; git stash push -q");
    world.runs(ONE, "repo", "git stash pop -q; git checkout -q two");
    world.runs(
        ONE,
        "repo",
        "echo landed >> one; echo new > new; git stash push -q -u",
    );
    world.runs(
        ONE,
        "linked",
        "echo landed >> one; echo new > new; git add .; git commit -qm 'on side'; echo landed >> two",
    );
    world.ends(ONE);
    let left = world.left();
    assert_eq!(of(&left, ONE)["stashes"].as_array().unwrap().len(), 1);

    sh(
        &world.at("repo"),
        "for f in one two; do echo landed >> $f; done; echo new > new; git add .; git commit -qm squashed; echo later >> two; git commit -qam later; git push -q origin main",
    );
    let left = world.left();
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    assert_eq!(world.told("repo", &[]), "No unfinished work was found.\n");
}

#[test]
fn a_stash_is_the_sessions_whose_call_made_it_while_another_ones_call_runs() {
    let world = World::new();
    world.starts(ONE, "build");
    world.starts(TWO, "stash");
    world.asks(ONE, "repo", "PreToolUse", "make");
    world.runs(TWO, "repo", "echo x >> two; git stash push -q");
    world.asks(ONE, "repo", "PostToolUse", "make");
    world.ends(ONE);
    world.ends(TWO);
    let left = world.left();
    assert_eq!(sessions(&left), [TWO], "{left:#}");
    assert_eq!(of(&left, TWO)["stashes"][0]["perhaps_its"], false);

    sh(
        &world.at("repo"),
        "id=$(git rev-parse stash@{0}); git stash drop -q; echo $id > ../id",
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    world.runs(ONE, "repo", "git stash store -m again $(cat ../id)");
    world.ends(ONE);
    assert_eq!(sessions(&world.left()), [TWO]);
}

#[test]
fn a_commit_no_call_made_is_under_the_session_that_wrote_what_it_holds() {
    let world = World::new();
    world.starts(ONE, "write");
    world.runs(ONE, "linked", "echo written >> one");
    world.ends(ONE);
    sh(
        &world.at("linked"),
        "git commit -qam 'by hand'; echo hand >> two; git commit -qam 'all by hand'",
    );
    let left = world.left();
    assert_eq!(of(&left, ONE)["commits"][0]["subject"], "by hand");
    let unknown = &left["session_not_known"]["commits"];
    assert_eq!(unknown[0]["subject"], "all by hand");
    assert_eq!(unknown.as_array().unwrap().len(), 1);
}
