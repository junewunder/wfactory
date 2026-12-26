#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const FIRST_LINE: &str = "This session leaves work of its own lying:";

struct World {
    dir: tempfile::TempDir,
    services: StandIn,
    kinds: &'static str,
    checks_too: bool,
}

fn a_second_later() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World {
            services: StandIn::install(dir.path().join("services")).unwrap(),
            dir,
            kinds: "every",
            checks_too: false,
        };
        std::fs::create_dir(world.at("repo")).unwrap();
        world.by_hand(
            "repo",
            "git init -q -b main; mkdir src; for f in one two three src/a; do echo first > $f; done; echo ignored > .gitignore; echo exit 0 > types.sh; git add .; git commit -qm first; git init -q --bare ../origin.git; git remote add origin ../origin.git; git push -q origin main; git worktree add -q -b side ../linked",
        );
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn by_hand(&self, folder: &str, script: &str) {
        let ran = command_in_world("sh", self.dir.path())
            .args(["-ec", script])
            .current_dir(self.at(folder))
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{script}: {ran:?}");
    }

    fn command(&self) -> Command {
        let usual = std::env::var_os("PATH").unwrap();
        let folders =
            std::iter::once(self.services.dir().to_path_buf()).chain(std::env::split_paths(&usual));
        let mut command = support::hook_factory(&self.at(""));
        command
            .args(["hook", "claude-code"])
            .current_dir(self.at("repo"))
            .env("PATH", std::env::join_paths(folders).unwrap())
            .env(RUNTIME_DIR_ENV, self.services.runtime_dir())
            .env("HOME", self.at(""))
            .env("HOOK_LEAVES", self.kinds)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.checks_too {
            command.env("HOOK_LEFT_UNCHECKED", "1");
        }
        command
    }

    fn hook(&self, session: &str, folder: &str, event: &str, fields: &Value) -> Option<Value> {
        let mut input =
            json!({"session_id": session, "cwd": self.at(folder), "hook_event_name": event});
        let fields = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(fields);
        let mut child = self.command().spawn().unwrap();
        write!(child.stdin.take().unwrap(), "{input}").unwrap();
        let ended = child.wait_with_output().unwrap();
        assert!(
            ended.status.success() && ended.stderr.is_empty(),
            "{ended:?}"
        );
        (!ended.stdout.is_empty()).then(|| serde_json::from_slice(&ended.stdout).unwrap())
    }

    fn starts(&self, session: &str) {
        let fields = json!({"source": "startup"});
        assert_eq!(self.hook(session, "repo", "SessionStart", &fields), None);
    }

    fn call(&self, session: &str, folder: &str, event: &str, script: &str, answer: &Value) {
        let call = json!({"tool_name": "Bash", "tool_use_id": script, "tool_input": {"command": script}, "tool_response": answer});
        assert_eq!(self.hook(session, folder, event, &call), None);
    }

    fn runs(&self, session: &str, folder: &str, script: &str) {
        self.call(session, folder, "PreToolUse", script, &json!({}));
        self.by_hand(folder, script);
        self.call(session, folder, "PostToolUse", script, &json!({}));
    }

    fn stop(&self, session: &str) -> Option<String> {
        self.stop_after(session, false)
    }

    fn stop_after(&self, session: &str, held_before: bool) -> Option<String> {
        let fields = json!({"stop_hook_active": held_before});
        let answer = self.hook(session, "repo", "Stop", &fields)?;
        assert_eq!(answer["decision"], "block", "{answer}");
        Some(answer["reason"].as_str().unwrap().to_owned())
    }

    #[track_caller]
    fn is_told(&self, session: &str, left: &[&str]) {
        let told = self.stop(session).unwrap_or_default();
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.first(), Some(&FIRST_LINE), "{told}");
        assert_eq!(lines[1..lines.len() - 1], *left, "{told}");
        assert!(told.ends_with("the next stop goes through."), "{told}");
    }

    #[track_caller]
    fn stops_unheld(&self, session: &str) {
        assert_eq!(self.stop(session), None);
        let failed: i64 = rusqlite::Connection::open(self.at("state/log.db"))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM event WHERE name IN ('hook.failed', 'hook.panicked', 'hook.over_time')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failed, 0);
    }

    fn commit(&self, folder: &str) -> String {
        let answer = command_in_world("git", self.dir.path())
            .args(["rev-parse", "HEAD"])
            .current_dir(self.at(folder))
            .output()
            .unwrap();
        String::from_utf8(answer.stdout).unwrap()[..10].to_owned()
    }
}

fn in_linked(world: &World, files: &str) -> String {
    let linked = world.at("linked");
    format!("- uncommitted in {}: {files}", Path::new(&linked).display())
}

#[test]
fn a_session_hears_once_of_each_thing_it_leaves() {
    let world = World::new();
    world.by_hand("repo", "git push -q -u origin main");
    world.starts(ONE);
    world.runs(ONE, "repo", "echo x >> two; git stash push -q -m later");
    world.runs(ONE, "repo", "echo x >> three; git commit -qam 'Add x'");
    world.runs(ONE, "repo", "echo x >> one; echo x > new");
    world.runs(ONE, "linked", "echo x >> one");
    assert_eq!(world.stop_after(ONE, true), None);
    world.is_told(
        ONE,
        &[
            &in_linked(&world, "one"),
            "- uncommitted: one, new",
            "- still stashed: stash@{0} (On main: later)",
            &format!(
                "- committed on main and on no remote: {} (Add x)",
                world.commit("repo")
            ),
        ],
    );
    assert_eq!(world.stop_after(ONE, true), None);
    world.stops_unheld(ONE);

    world.runs(ONE, "repo", "echo x >> src/a");
    world.is_told(ONE, &["- uncommitted: src/a"]);
    a_second_later();
    world.runs(ONE, "repo", "git add .; git commit -qm all; git push -q");
    world.runs(ONE, "repo", "git stash drop -q; echo again >> one");
    world.is_told(ONE, &["- uncommitted: one"]);
    world.runs(ONE, "repo", "git checkout -q one");
    world.stops_unheld(ONE);
    world.runs(ONE, "repo", "echo again >> one");
    world.is_told(ONE, &["- uncommitted: one"]);
}

#[test]
fn what_others_did_or_was_there_before_or_is_ignored_brings_nothing() {
    let world = World::new();
    world.by_hand(
        "repo",
        "git push -q -u origin main; echo hand >> two; git stash push -q; echo hand >> three; git commit -qam 'By hand'; echo draft > draft",
    );
    world.starts(ONE);
    world.starts(TWO);
    world.runs(TWO, "repo", "echo two >> one");
    world.runs(TWO, "repo", "echo two >> two; git stash push -q two");
    world.runs(
        TWO,
        "repo",
        "echo two >> src/a; git commit -qm 'By two' src/a",
    );
    world.by_hand("repo", "echo hand > by-hand");
    world.stops_unheld(ONE);

    world.runs(ONE, "repo", "echo mine > ignored");
    world.runs(ONE, "repo", "echo more >> draft");
    world.runs(ONE, "repo", "echo draft > draft");
    world.stops_unheld(ONE);

    world.runs(ONE, "repo", "echo mine > mine");
    world.is_told(ONE, &["- uncommitted: mine"]);
    let told = world.stop(TWO).unwrap();
    assert!(
        told.contains("- uncommitted: one\n- still stashed: stash@{0} "),
        "{told}"
    );
    assert!(told.contains(" (By two)\n"), "{told}");
    assert!(!told.contains("(By hand)"), "{told}");
}

#[test]
fn a_possible_partial_commit_is_not_enough_to_hold_a_session_at_stop() {
    let world = World::new();
    world.starts(ONE);
    world.runs(ONE, "repo", "echo mine >> one");
    a_second_later();
    world.by_hand(
        "repo",
        "echo hand >> one; git commit -qam both; echo later >> one",
    );
    world.stops_unheld(ONE);
}

#[test]
fn a_file_someone_changes_while_a_command_of_the_session_runs_on_is_not_called_its_own() {
    let world = World::new();
    let left_running = json!({"backgroundTaskId": "b1"});
    world.starts(ONE);
    world.call(ONE, "repo", "PreToolUse", "serve", &json!({}));
    world.call(ONE, "repo", "PostToolUse", "serve", &left_running);
    world.runs(ONE, "repo", "echo mine >> one");
    world.by_hand("repo", "echo hand >> one; echo hand >> two");
    world.runs(ONE, "repo", "true");
    world.is_told(ONE, &["- uncommitted: one"]);
}

#[test]
fn commits_are_told_only_where_their_branch_follows_one_that_is_there() {
    let world = World::new();
    world.starts(ONE);
    world.runs(ONE, "linked", "echo x >> one; git commit -qam 'On side'");
    world.stops_unheld(ONE);
    world.by_hand("linked", "git branch -q --set-upstream-to main");
    world.stops_unheld(ONE);
    world.by_hand(
        "linked",
        "git push -q -u origin side; git push -q origin :side",
    );
    world.stops_unheld(ONE);

    world.by_hand("linked", "git push -q -u origin HEAD~1:refs/heads/side");
    let commit = world.commit("linked");
    world.is_told(
        ONE,
        &[&format!(
            "- committed on side and on no remote: {commit} (On side)"
        )],
    );
}

#[test]
fn a_factory_picks_what_its_sessions_are_told_of() {
    let world = World {
        kinds: "stashed",
        ..World::new()
    };
    world.by_hand("repo", "git push -q -u origin main");
    world.starts(ONE);
    world.runs(
        ONE,
        "repo",
        "echo x >> three; git commit -qam x; echo x >> one",
    );
    world.stops_unheld(ONE);
    world.runs(ONE, "repo", "git stash push -q -m later");
    world.is_told(ONE, &["- still stashed: stash@{0} (On main: later)"]);
}

#[test]
fn a_session_that_also_left_a_check_is_stopped_once_with_both() {
    let world = World {
        checks_too: true,
        ..World::new()
    };
    world.by_hand("repo", "git switch -q -c work");
    world.starts(ONE);
    world.runs(ONE, "repo", "echo x >> src/a");
    let told = world.stop(ONE).unwrap();
    for says in [
        "- types, for src/a: not run",
        FIRST_LINE,
        "- uncommitted: src/a\n",
    ] {
        assert_eq!(told.matches(says).count(), 1, "{says}\n{told}");
    }
    assert_eq!(world.stop_after(ONE, true), None);
}
