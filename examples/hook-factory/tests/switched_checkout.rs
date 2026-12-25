#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const COMMIT: &str = "git commit -m 'Fix the login'";
const GUARD: &str = "guards=switched-checkout";

struct World {
    dir: tempfile::TempDir,
}

struct Session<'a> {
    world: &'a World,
    id: &'a str,
    subagent: Option<&'a str>,
    folder: PathBuf,
}

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main", "checkout"]);
        let world = World { dir };
        let checkout = world.checkout();
        git(&checkout, &["commit", "-q", "--allow-empty", "-m", "Start"]);
        git(&checkout, &["switch", "-q", "-c", "topic"]);
        git(
            &checkout,
            &["commit", "-q", "--allow-empty", "-m", "Theirs"],
        );
        git(&checkout, &["switch", "-q", "main"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn checkout(&self) -> PathBuf {
        self.at("checkout")
    }

    fn session<'a>(&'a self, id: &'a str) -> Session<'a> {
        Session {
            world: self,
            id,
            subagent: None,
            folder: self.checkout(),
        }
    }

    fn command(&self, args: &[&str], packs: &str) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.checkout())
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_PACKS", packs)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }

    fn log(&self) -> String {
        let log = self.command(&["log", "--json"], GUARD).output().unwrap();
        String::from_utf8(log.stdout).unwrap()
    }

    fn holds_without_a_fault(&self) {
        let log = self.log();
        for fault in ["guard.broke", "guard.not_followed"] {
            assert!(!log.contains(fault), "{log}");
        }
    }
}

impl Session<'_> {
    fn hears(&self, event: &str, command: &str, run: &mut Command) -> Option<Value> {
        let input = json!({
            "session_id": self.id,
            "agent_id": self.subagent,
            "cwd": self.folder,
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_use_id": command,
            "tool_input": {"command": command},
            "tool_response": {"stdout": ""},
        });
        let mut hook = run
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
        (!output.stdout.is_empty()).then(|| serde_json::from_slice(&output.stdout).unwrap())
    }

    fn hook(&self) -> Command {
        self.world.command(&["hook", "claude-code"], GUARD)
    }

    fn before(&self, command: &str) -> Option<String> {
        let said = self.hears("PreToolUse", command, &mut self.hook())?;
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(said["permissionDecisionReason"].as_str()?.to_owned())
    }

    fn after(&self, command: &str) {
        let said = self.hears("PostToolUse", command, &mut self.hook());
        assert_eq!(said, None, "{command}");
    }

    fn runs(&self, command: &str, does: impl FnOnce()) {
        assert_eq!(self.before(command), None, "{command}");
        does();
        self.after(command);
    }
}

#[test]
fn a_commit_after_a_switch_made_elsewhere_is_refused_once_with_both_branches_and_the_way_back() {
    let world = World::new();
    let session = world.session("one");
    session.runs("ls", || {});
    git(&world.checkout(), &["switch", "-q", "topic"]);
    session.runs("cargo test", || {});
    let said = session.before(COMMIT).unwrap();
    for told in [
        "from the branch main to the branch topic",
        "on main is \"Start\" (",
        "on topic is \"Theirs\" (",
        "`git switch main`",
        "Sent again, the same call passes.",
    ] {
        assert!(said.contains(told), "{told}: {said}");
    }
    assert!(!said.contains("guards allow"), "{said}");
    session.runs(COMMIT, || {});
    session.runs("git push", || {});
    let log = world.log();
    assert!(log.contains("known_branch.moved"), "{log}");
    world.holds_without_a_fault();
}

#[test]
fn every_way_to_act_on_the_branch_is_refused_and_a_first_call_never_is() {
    let world = World::new();
    let checkout = world.checkout();
    for (nth, acts) in [
        "git merge topic",
        "git rebase main",
        "git reset --hard HEAD~1",
        "git push",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("s{nth}");
        let session = world.session(&id);
        session.runs("ls", || {});
        git(&checkout, &["switch", "-q", "topic"]);
        assert_eq!(world.session(&format!("new{nth}")).before(acts), None);
        assert!(session.before(acts).is_some(), "{acts}");
        git(&checkout, &["switch", "-q", "main"]);
    }
    world.holds_without_a_fault();
}

#[test]
fn a_switch_the_session_made_itself_is_no_surprise() {
    let world = World::new();
    let checkout = world.checkout();
    let session = world.session("one");
    for (command, to) in [
        ("git switch topic", "topic"),
        ("cargo build && git checkout main && cargo test", "main"),
        ("./release.sh", "topic"),
    ] {
        session.runs(command, || git(&checkout, &["switch", "-q", to]));
        session.runs(COMMIT, || {});
    }
    git(&checkout, &["switch", "-q", "main"]);
    session.runs("git switch topic && git commit -m x", || {
        git(&checkout, &["switch", "-q", "topic"]);
    });
    session.runs(COMMIT, || {});
    world.holds_without_a_fault();
}

#[test]
fn commits_from_elsewhere_on_the_same_branch_are_no_switch() {
    let world = World::new();
    let session = world.session("one");
    session.runs("ls", || {});
    let more = ["commit", "-q", "--allow-empty", "-m", "More"];
    git(&world.checkout(), &more);
    session.runs(COMMIT, || {});
    world.holds_without_a_fault();
}

#[test]
fn a_subagent_that_switches_in_a_work_tree_of_its_own_never_stops_its_parent() {
    let world = World::new();
    let theirs = world.at("theirs");
    let add = ["worktree", "add", "-q", "-b", "helper", "../theirs"];
    git(&world.checkout(), &add);
    let parent = world.session("one");
    let subagent = Session {
        subagent: Some("helper"),
        folder: theirs.clone(),
        ..world.session("one")
    };
    parent.runs("ls", || {});
    subagent.runs("git switch topic", || {
        git(&theirs, &["switch", "-q", "topic"]);
    });
    subagent.runs(COMMIT, || {});
    parent.runs(COMMIT, || {});
    git(&theirs, &["switch", "-q", "helper"]);
    parent.runs("git push", || {});
    let said = subagent.before(COMMIT).unwrap();
    assert!(said.contains("topic to the branch helper"), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_move_to_a_detached_head_counts_as_a_switch() {
    let world = World::new();
    let checkout = world.checkout();
    let session = world.session("one");
    session.runs("ls", || {});
    git(&checkout, &["switch", "-q", "--detach"]);
    let said = session.before(COMMIT).unwrap();
    assert!(said.contains("to a detached head at "), "{said}");
    git(&checkout, &["switch", "-q", "main"]);
    let said = session.before(COMMIT).unwrap();
    assert!(said.contains("`git switch --detach "), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_branch_that_is_gone_is_made_again_at_the_commit_the_session_left_it_on() {
    let world = World::new();
    let checkout = world.checkout();
    git(&checkout, &["switch", "-q", "topic"]);
    let session = world.session("one");
    session.runs("ls", || {});
    git(&checkout, &["switch", "-q", "main"]);
    git(&checkout, &["branch", "-q", "-D", "topic"]);
    let said = session.before(COMMIT).unwrap();
    let back = said.split('`').nth(1).unwrap();
    assert!(back.starts_with("git switch -c topic "), "{said}");
    let args: Vec<&str> = back.split(' ').skip(1).collect();
    git(&checkout, &args);
    world.holds_without_a_fault();
}

#[test]
fn a_switch_another_session_made_during_a_long_call_is_told_too() {
    let world = World::new();
    let checkout = world.checkout();
    let (mine, other) = (world.session("mine"), world.session("other"));
    mine.runs("cargo test", || {
        other.runs("git switch topic", || {
            git(&checkout, &["switch", "-q", "topic"]);
        });
    });
    other.runs(COMMIT, || {});
    let said = mine.before(COMMIT).unwrap();
    assert!(said.contains("main to the branch topic"), "{said}");
    world.holds_without_a_fault();
}

#[test]
fn a_call_that_touches_no_git_runs_no_more_git_for_this_guard() {
    let world = World::new();
    let programs = world.at("programs");
    let asked = world.at("asked");
    std::fs::create_dir(&programs).unwrap();
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let counting = programs.join("git");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        asked.display(),
        real.display()
    );
    os::write_program(&counting, &script).unwrap();
    let path = std::env::join_paths(
        std::iter::once(programs).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let git_runs = |command: &str| {
        let session = world.session("one");
        for event in ["PreToolUse", "PostToolUse"] {
            let mut hook = session.hook();
            session.hears(event, command, hook.env("PATH", &path));
        }
        let runs = std::fs::read_to_string(&asked).unwrap_or_default();
        let _ = std::fs::remove_file(&asked);
        runs
    };
    world
        .session("the state directory is made")
        .runs("ls", || {});
    assert_eq!(git_runs("ls"), "");
    git(&world.checkout(), &["switch", "-q", "topic"]);
    assert_eq!(git_runs("cargo test"), "");
    assert_ne!(
        git_runs(COMMIT),
        "",
        "the counting git is not the one asked"
    );
    world.holds_without_a_fault();
}
