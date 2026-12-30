#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const SESSION: &str = "0193b3c4-unchecked";
const TYPES_NEVER_RAN: &str =
    "- types, for src/a: not run: no pass or failure is on record for these files.";
const RUN_TYPES: &str = "Call run_check with check \"types\".";
const LONG_BEFORE: &str = "2001-01-01T00:00:00Z";
const RUNS_ON: &str = "sleep 60";
const SHORTER_THAN_THE_LOOKUP_MAY_TAKE_MS: &str = "1000";
const TRIES_ON_A_BUSY_MACHINE: usize = 5;

struct World {
    services: StandIn,
    dir: tempfile::TempDir,
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World {
            services: StandIn::install(dir.path().join("services")).unwrap(),
            dir,
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        for file in ["src/a", "src/b", "docs/a"] {
            world.put(file, "first\n");
        }
        world.put("types.sh", "exit 0");
        world.put("pages.sh", "exit 0");
        world.commits("first");
        world.git(&["checkout", "-q", "-b", "work"]);
        world
    }

    fn begun() -> World {
        let world = World::new();
        world.starts();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = self.git_in(&self.repo(), args).output().unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn git_in(&self, folder: &Path, args: &[&str]) -> Command {
        let mut git = command_in_world("git", self.dir.path());
        git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(folder);
        git
    }

    fn another_commits(&self, branch: &str, file: &str) {
        let folder = self.at("of-another");
        let repo = self.repo();
        let on_branch = format!("+HEAD:refs/heads/{branch}");
        if !folder.exists() {
            self.git(&["clone", "-q", ".", folder.to_str().unwrap()]);
        }
        let run = |args: &[&str]| {
            let mut git = self.git_in(&folder, args);
            git.env("GIT_AUTHOR_DATE", LONG_BEFORE)
                .env("GIT_COMMITTER_DATE", LONG_BEFORE);
            let ran = git.output().unwrap();
            assert!(ran.status.success(), "{args:?}: {ran:?}");
        };
        std::fs::write(folder.join(file), format!("by another on {branch}\n")).unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "by another"]);
        run(&["push", "-q", repo.to_str().unwrap(), &on_branch]);
    }

    fn sends_to_the_background(&self, task: &str) {
        let mut call = json!({
            "tool_name": "Bash",
            "tool_input": {"command": "make", "run_in_background": true},
            "tool_use_id": task,
        });
        assert_eq!(self.hook("PreToolUse", &call), None);
        call["tool_response"] = json!({"stdout": "", "backgroundTaskId": task});
        assert_eq!(self.hook("PostToolUse", &call), None);
    }

    fn hears_the_end_of(&self, task: &str) {
        let notice = format!(
            "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n</task-notification>"
        );
        assert_eq!(
            self.hook("UserPromptSubmit", &json!({"prompt": notice})),
            None
        );
    }

    fn commits(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", message]);
    }

    fn command(&self, args: &[&str], programs_first: Option<&Path>) -> Command {
        let usual = std::env::var_os("PATH").unwrap();
        let folders = programs_first
            .map(Path::to_path_buf)
            .into_iter()
            .chain([self.services.dir().to_path_buf()])
            .chain(std::env::split_paths(&usual));
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("PATH", std::env::join_paths(folders).unwrap())
            .env(RUNTIME_DIR_ENV, self.services.runtime_dir())
            .env("HOME", self.at(""))
            .env("XDG_CACHE_HOME", self.at("cache"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_LEFT_UNCHECKED", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("CLAUDE_CODE_SESSION_ID", SESSION)
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn answer_of(&self, mut hook: Command, event: &str, fields: &Value) -> Option<Value> {
        let mut input =
            json!({"session_id": SESSION, "cwd": self.repo(), "hook_event_name": event});
        let fields = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(fields);
        let mut child = hook.spawn().unwrap();
        write!(child.stdin.take().unwrap(), "{input}").unwrap();
        let ended = child.wait_with_output().unwrap();
        assert!(ended.status.success(), "{ended:?}");
        (!ended.stdout.is_empty()).then(|| serde_json::from_slice(&ended.stdout).unwrap())
    }

    fn hook(&self, event: &str, fields: &Value) -> Option<Value> {
        self.answer_of(self.command(&["hook", "claude-code"], None), event, fields)
    }

    fn starts(&self) {
        assert_eq!(
            self.hook("SessionStart", &json!({"source": "startup"})),
            None
        );
    }

    fn prompt(&self) {
        assert_eq!(
            self.hook("UserPromptSubmit", &json!({"prompt": "go"})),
            None
        );
    }

    fn calls(&self, tool: &str, input: &Value, does: impl FnOnce()) {
        let mut call = json!({"tool_name": tool, "tool_input": input, "tool_use_id": "t1"});
        assert_eq!(self.hook("PreToolUse", &call), None);
        does();
        call["tool_response"] = json!({});
        assert_eq!(self.hook("PostToolUse", &call), None);
    }

    fn edits(&self, file: &str, text: &str) {
        let input = json!({"file_path": self.repo().join(file)});
        self.calls("Edit", &input, || self.put(file, text));
    }

    fn runs(&self, command: &str, does: impl FnOnce()) {
        self.calls("Bash", &json!({"command": command}), does);
    }

    fn stop(&self) -> Option<String> {
        self.stop_with(None)
    }

    fn stop_with(&self, programs_first: Option<&Path>) -> Option<String> {
        let hook = self.command(&["hook", "claude-code"], programs_first);
        let answer = self.answer_of(hook, "Stop", &json!({"stop_hook_active": false}))?;
        assert_eq!(answer["decision"], "block", "{answer}");
        Some(answer["reason"].as_str().unwrap().to_owned())
    }

    fn stops_unheld(&self) {
        assert_eq!(self.stop(), None);
        assert_eq!(self.failures(), [""; 0]);
    }

    #[track_caller]
    fn is_told(&self, lines: &[&str]) {
        let told = self.stop().unwrap_or_default();
        for line in lines {
            assert!(told.lines().any(|said| said == *line), "{line}\n{told}");
        }
        let checks = |lines: &mut dyn Iterator<Item = &str>| {
            lines.filter(|line| line.starts_with("- ")).count()
        };
        assert_eq!(
            checks(&mut told.lines()),
            checks(&mut lines.iter().copied()),
            "{told}"
        );
    }

    fn failures(&self) -> Vec<String> {
        rusqlite::Connection::open(self.at("state/log.db"))
            .unwrap()
            .prepare("SELECT fields FROM event WHERE name IN ('hook.failed', 'hook.panicked', 'hook.over_time') ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn a_git_that(&self, does: &str) -> PathBuf {
        let folder = self.at("another-git");
        std::fs::create_dir_all(&folder).unwrap();
        os::write_program(folder.join("git"), format!("#!/bin/sh\n{does}\n")).unwrap();
        folder
    }

    fn serves(&self) -> Server {
        let mut child = self
            .command(&["mcp"], None)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Server {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.command(&["job", "sweep"], None).output();
    }
}

impl Server {
    fn checks(&mut self, arguments: &Value) -> String {
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "run_check", "arguments": arguments},
        });
        writeln!(self.stdin, "{call}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn an_edit_with_no_check_is_told_once_with_the_check_and_the_next_stop_goes_through() {
    let world = World::begun();
    world.prompt();
    world.edits("src/a", "second\n");
    world.is_told(&[TYPES_NEVER_RAN, RUN_TYPES]);
    let next = world.hook("Stop", &json!({"stop_hook_active": true}));
    assert_eq!(next, None, "nothing ran, and it was told already");
}

#[test]
fn a_change_from_before_the_session_calls_for_nothing_until_the_session_touches_it() {
    let world = World::new();
    world.put("src/b", "committed on the branch before\n");
    world.commits("before");
    world.put("src/a", "the person's draft\n");
    world.put("src/new", "the person's new file\n");
    world.starts();
    world.stops_unheld();
    world.edits("docs/a", "second\n");
    let only_pages = [
        "- pages, for docs/a: not run: no pass or failure is on record for these files.",
        "Call run_check with check \"pages\".",
    ];
    world.is_told(&only_pages);
    world.runs("git stash && git stash pop", || {
        world.git(&["stash", "-q", "-u"]);
        world.git(&["stash", "pop", "-q"]);
    });
    world.is_told(&only_pages);
    world.edits("src/a", "the person's draft, edited\n");
    world.is_told(&[
        only_pages[0],
        TYPES_NEVER_RAN,
        "Call run_check with check \"needed\".",
    ]);
}

#[test]
fn a_session_that_only_answered_hears_nothing_of_what_others_write_meanwhile() {
    let world = World::begun();
    let another_writes = || world.put("src/a", "by another\n");
    world.calls("Read", &json!({"file_path": "src/a"}), another_writes);
    world.runs("git log -3 | cat; grep -rn first src", || {
        world.put("src/b", "by another\n");
    });
    world.stops_unheld();
    world.runs("make", || {});
    world.put("src/c", "by another\n");
    world.stops_unheld();
    world.edits("docs/a", "second\n");
    world.is_told(&[
        "- pages, for docs/a: not run: no pass or failure is on record for these files.",
    ]);
}

#[test]
fn what_a_command_writes_or_deletes_counts_also_once_committed_and_not_once_taken_back() {
    let world = World::begun();
    world.runs("make", || {
        world.put("src/a", "second\n");
        std::fs::remove_file(world.repo().join("src/b")).unwrap();
    });
    let both =
        "- types, for src/a, src/b: not run: no pass or failure is on record for these files.";
    world.is_told(&[both]);
    world.runs("git commit -qam second", || world.commits("second"));
    world.is_told(&[both]);
    world.runs("git reset --hard main", || {
        world.git(&["reset", "-q", "--hard", "main"]);
    });
    world.stops_unheld();
}

#[test]
fn a_command_cut_off_by_the_next_prompt_wrote_nothing_after_it() {
    let world = World::begun();
    let cut_off =
        json!({"tool_name": "Bash", "tool_input": {"command": "make"}, "tool_use_id": "t1"});
    assert_eq!(world.hook("PreToolUse", &cut_off), None);
    world.prompt();
    world.put("src/a", "by another\n");
    world.stops_unheld();
    world.edits("src/a", "second\n");
    world.is_told(&[TYPES_NEVER_RAN]);
}

#[test]
fn a_failure_is_told_as_one_a_running_check_as_running_and_a_pass_not_at_all() {
    let world = World::begun();
    let mut server = world.serves();
    world.runs("make", || {
        world.put("src/a", "second\n");
        world.put("types.sh", "exit 1");
    });
    let failed = server.checks(&json!({"check": "types"}));
    assert!(failed.contains("failed"), "{failed}");
    let told = world.stop().unwrap();
    assert!(
        told.contains("- types, for src/a: failed, as job "),
        "{told}"
    );
    assert!(
        told.contains("Fix what failed, then call run_check with check \"types\"."),
        "{told}"
    );

    world.edits("types.sh", "exit 0");
    let passed = server.checks(&json!({"check": "types"}));
    assert!(passed.contains("passed"), "{passed}");
    world.stops_unheld();

    world.edits("types.sh", RUNS_ON);
    server.checks(&json!({"check": "types", "wait_seconds": 0}));
    let told = world.stop().unwrap();
    assert!(
        told.contains("- types, for src/a: still running on these files, as job "),
        "{told}"
    );
    assert!(
        told.contains("To hear how it ends, call run_check with check \"types\"."),
        "{told}"
    );
    world.edits("src/b", "third\n");
    let told = world.stop().unwrap();
    assert!(
        told.contains(": still running but started before the files last changed, as job "),
        "{told}"
    );
}

#[test]
fn a_change_in_another_work_tree_is_told_with_the_directory_to_check() {
    let world = World::begun();
    let side = world.at("side");
    let side_name = side.to_str().unwrap();
    world.git(&["worktree", "add", "-q", "-b", "side", side_name]);
    let file = side.join("src/a");
    world.calls("Edit", &json!({"file_path": file}), || {
        std::fs::write(&file, "second\n").unwrap();
    });
    let call = format!("Call run_check with check \"types\" and directory {side_name:?}.");
    world.is_told(&[TYPES_NEVER_RAN, &call]);
}

#[test]
fn a_lookup_that_fails_or_outlasts_two_seconds_lets_the_stop_through() {
    let world = World::begun();
    world.edits("src/a", "second\n");
    assert_eq!(world.stop_with(Some(&world.a_git_that("exit 1"))), None);
    let slow = world.a_git_that("exec sleep 60");
    let began = os::call_began();
    assert_eq!(world.stop_with(Some(&slow)), None);
    let took = began.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
    let failures = world.failures();
    assert_eq!(failures.len(), 2, "{failures:?}");
    assert!(failures[1].contains("took over 2s"), "{failures:?}");
    world.is_told(&[TYPES_NEVER_RAN]);
}

#[test]
fn a_state_that_stays_locked_is_named_as_the_failure_also_of_a_stop_with_a_short_limit() {
    let world = World::begun();
    world.edits("src/a", "second\n");
    let holds = rusqlite::Connection::open(world.at("state/state.db")).unwrap();
    holds.execute_batch("BEGIN IMMEDIATE").unwrap();
    let names_the_lock = (0..TRIES_ON_A_BUSY_MACHINE).any(|_| {
        let mut hook = world.command(&["hook", "claude-code"], None);
        hook.env("HOOK_LIMIT_MS", SHORTER_THAN_THE_LOOKUP_MAY_TAKE_MS);
        let fields = json!({"stop_hook_active": false});
        assert_eq!(world.answer_of(hook, "Stop", &fields), None);
        let log = rusqlite::Connection::open(world.at("state/log.db")).unwrap();
        log.query_row(
            "SELECT count(*) > 0 FROM event WHERE name = 'hook.failed'
             AND json_extract(fields, '$.handler') = 'what the session left unchecked'
             AND json_extract(fields, '$.error') LIKE '%database is locked%'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    });
    assert!(names_the_lock, "{:?}", world.failures());
    holds.execute_batch("COMMIT").unwrap();
    world.is_told(&[TYPES_NEVER_RAN]);
}

#[test]
fn a_lanes_session_hears_nothing() {
    let world = World::begun();
    world.edits("src/a", "second\n");
    let mut hook = world.command(&["hook", "claude-code"], None);
    hook.envs([("WF_UNIT", "7"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "2")]);
    assert_eq!(world.answer_of(hook, "Stop", &json!({})), None);
    world.is_told(&[TYPES_NEVER_RAN]);
}

#[test]
fn what_another_committed_calls_for_nothing_once_checked_out_until_the_session_edits_there() {
    let world = World::new();
    world.another_commits("feature", "src/a");
    world.another_commits("feature", "src/b");
    world.starts();
    world.runs("git checkout feature", || {
        world.git(&["checkout", "-q", "feature"]);
    });
    world.stops_unheld();
    world.edits("src/a", "edited there\n");
    world.is_told(&[TYPES_NEVER_RAN, RUN_TYPES]);
    world.runs("git commit -qam edited", || world.commits("edited"));
    world.is_told(&[TYPES_NEVER_RAN, RUN_TYPES]);
}

#[test]
fn a_pull_of_what_another_committed_calls_for_nothing_beside_the_sessions_own_commit() {
    let world = World::begun();
    world.another_commits("theirs", "src/b");
    world.runs("git pull . theirs", || {
        world.git(&["pull", "-q", "--ff-only", ".", "theirs"]);
    });
    world.stops_unheld();
    world.runs("make && git commit -qam own", || {
        world.put("src/a", "second\n");
        world.commits("own");
    });
    world.is_told(&[TYPES_NEVER_RAN]);
    world.another_commits("theirs", "src/c");
    world.runs("git pull --rebase . theirs", || {
        world.git(&["pull", "-q", "--rebase", ".", "theirs"]);
    });
    world.is_told(&[TYPES_NEVER_RAN]);
    world.another_commits("theirs", "src/d");
    world.runs("git merge --no-commit theirs", || {
        world.git(&["merge", "-q", "--no-ff", "--no-commit", "theirs"]);
    });
    world.is_told(&[TYPES_NEVER_RAN]);
    world.runs("git commit -qm merged", || world.commits("merged"));
    world.is_told(&[TYPES_NEVER_RAN]);
}

#[test]
fn a_command_in_the_background_wrote_what_changed_while_it_ran_and_nothing_after_its_end() {
    let world = World::begun();
    let lists = |tasks: Value| {
        let fields = json!({"stop_hook_active": true, "background_tasks": tasks});
        assert_eq!(world.hook("Stop", &fields), None);
    };
    world.sends_to_the_background("b1");
    world.hears_the_end_of("b1");
    world.put("src/b", "after a notice\n");
    world.sends_to_the_background("b2");
    world.calls("TaskStop", &json!({"task_id": "b2"}), || {});
    world.put("src/c", "after a call that stops it\n");
    world.stops_unheld();
    world.sends_to_the_background("b3");
    lists(json!([{"id": "b3"}]));
    world.put("src/a", "by the command\n");
    world.is_told(&[TYPES_NEVER_RAN]);
    lists(json!([]));
    world.put("src/b", "after a stop that lists it no more\n");
    world.is_told(&[TYPES_NEVER_RAN]);
}
