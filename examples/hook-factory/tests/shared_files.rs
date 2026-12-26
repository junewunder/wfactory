#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const MAY_GO_ON: &str = "Both sessions may go on.";

struct World {
    dir: tempfile::TempDir,
}

fn sh_at(folder: &Path, script: &str, date: Option<&str>) {
    let mut command = command_in_world("sh", folder);
    command
        .args(["-ec", script])
        .current_dir(folder)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com");
    if let Some(date) = date {
        command.env("GIT_COMMITTER_DATE", date);
    }
    let ran = command.output().unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
}

fn shell(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": "s", "tool_input": {"command": command}, "tool_response": {}})
}

fn read() -> Value {
    json!({"tool_name": "Read", "tool_use_id": "r", "tool_input": {"file_path": "other"}, "tool_response": {}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        sh_at(
            &world.repo(),
            "git init -q -b main; mkdir sub; for f in README.md other sub/a; do echo first > $f; done; echo ignored > .gitignore; git add .; git commit -qm first; git worktree add -q ../linked",
            Some("2026-01-01T00:00:00Z"),
        );
        for (session, asked) in [(ONE, "Fold the paper"), (TWO, "Staple the paper")] {
            world.asked(session, asked);
            world.starts(session);
        }
        world
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn asked(&self, session: &str, text: &str) {
        let project = self.folder(".claude/projects/-repo");
        std::fs::create_dir_all(&project).unwrap();
        let line = json!({"type": "user", "uuid": "u", "sessionId": session, "timestamp": "2026-01-01T00:00:00Z", "message": {"role": "user", "content": text}});
        std::fs::write(project.join(format!("{session}.jsonl")), line.to_string()).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.folder(""))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("WF_STATE_DIR", self.folder("state"))
            .env("HOOK_SHARED_FILES", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS")
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook_as(
        &self,
        set: impl Fn(&mut Command),
        (app, session): (&str, &str),
        event: &str,
        fields: &Value,
    ) -> Option<String> {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut command = self.command(&["hook", app]);
        set(&mut command);
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        let told = &reply["hookSpecificOutput"];
        assert_eq!(
            told["permissionDecision"],
            Value::Null,
            "nothing is refused"
        );
        let cursors = reply["additional_context"].as_str();
        cursors
            .or(told["additionalContext"].as_str())
            .map(str::to_owned)
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> Option<String> {
        self.hook_as(|_| {}, ("claude-code", session), event, fields)
    }

    fn starts(&self, session: &str) {
        self.hook(session, "SessionStart", &json!({"source": "startup"}));
    }

    fn calls_as(
        &self,
        set: impl Fn(&mut Command) + Copy,
        who: (&str, &str),
        call: &Value,
        meanwhile: impl FnOnce(),
    ) -> [Option<String>; 2] {
        let before = self.hook_as(set, who, "PreToolUse", call);
        meanwhile();
        [before, self.hook_as(set, who, "PostToolUse", call)]
    }

    fn calls(&self, session: &str, call: &Value, script: &str) -> [Option<String>; 2] {
        self.calls_as(
            |_| {},
            ("claude-code", session),
            call,
            || sh_at(&self.repo(), script, None),
        )
    }

    fn runs(&self, session: &str, script: &str) -> [Option<String>; 2] {
        self.calls(session, &shell("make it so"), script)
    }

    fn edits(&self, session: &str, file: &str) -> [Option<String>; 2] {
        let call = json!({"tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": self.repo().join(file)}, "tool_response": {}});
        self.calls(session, &call, &format!("echo {session} >> {file}"))
    }

    fn reads(&self, session: &str) -> [Option<String>; 2] {
        self.calls(session, &read(), "true")
    }
}

const NOTHING: [Option<String>; 2] = [None, None];

fn assert_tells(told: Option<&String>, file: &str, request: &str) {
    let told = told.expect("something is told");
    for said in [
        &format!("{file} (last less than a minute ago)"),
        &format!("That session was asked: \"{request}\""),
        MAY_GO_ON,
    ] {
        assert!(told.contains(said), "no {said:?} in {told}");
    }
}

#[test]
fn the_later_session_is_told_before_its_edit_and_the_other_at_its_next_call_each_once() {
    let world = World::new();
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    let [before, after] = world.edits(TWO, "README.md");
    assert_tells(before.as_ref(), "README.md", "Fold the paper");
    assert_eq!(after, None);
    let [before, after] = world.reads(ONE);
    assert_tells(before.as_ref(), "README.md", "Staple the paper");
    assert_eq!(after, None);
    for session in [ONE, TWO, ONE] {
        assert_eq!(world.edits(session, "README.md"), NOTHING);
        assert_eq!(world.runs(session, "echo x >> README.md"), NOTHING);
    }

    assert_eq!(world.edits(ONE, "sub/a"), NOTHING);
    let [before, _] = world.edits(TWO, "sub/a");
    assert_tells(before.as_ref(), "sub/a", "Fold the paper");
}

#[test]
fn a_session_whose_script_changed_the_file_is_told_in_the_answer_of_that_call() {
    let world = World::new();
    assert_eq!(
        world.runs(ONE, "echo x >> README.md; echo x > new"),
        NOTHING
    );
    let [before, after] = world.runs(TWO, "echo y >> README.md; echo y > new; echo y >> other");
    assert_eq!(before, None);
    let after = after.unwrap();
    assert_tells(Some(&after), "README.md", "Fold the paper");
    assert_tells(Some(&after), "new", "Fold the paper");
    assert!(!after.contains("other (last"), "{after}");
    let [before, after] = world.runs(ONE, "true");
    assert_tells(before.as_ref(), "README.md", "Staple the paper");
    assert_eq!(after, None);
}

#[test]
fn a_file_git_ignores_is_never_committed_so_both_hear_of_it() {
    let world = World::new();
    assert_eq!(world.edits(ONE, "ignored"), NOTHING);
    let [before, _] = world.edits(TWO, "ignored");
    assert_tells(before.as_ref(), "ignored", "Fold the paper");
}

#[test]
fn the_same_path_in_two_work_trees_is_two_files() {
    let world = World::new();
    let linked = world.folder("linked");
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    let there = linked.join("README.md");
    let write = json!({"cwd": linked, "tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": there}, "tool_response": {}});
    assert_eq!(
        world.calls(TWO, &write, "echo x >> ../linked/README.md"),
        NOTHING
    );
    let mut script = shell("make it so");
    script["cwd"] = json!(linked);
    assert_eq!(
        world.calls(TWO, &script, "echo y >> ../linked/README.md"),
        NOTHING
    );
    assert_eq!(world.reads(ONE), NOTHING);
}

#[test]
fn what_the_other_session_committed_is_not_told_of_also_when_the_file_changes_later() {
    let world = World::new();
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    assert_eq!(world.runs(ONE, "git commit -qam mine"), NOTHING);
    for _ in 0..2 {
        assert_eq!(world.edits(TWO, "README.md"), NOTHING);
        assert_eq!(world.runs(TWO, "echo x >> README.md"), NOTHING);
    }
    assert_eq!(world.reads(ONE), NOTHING);
}

#[test]
fn a_change_committed_before_the_other_session_could_hear_of_it_is_not_told() {
    let world = World::new();
    world.edits(ONE, "README.md");
    assert!(world.edits(TWO, "README.md")[0].is_some());
    sh_at(&world.repo(), "git commit -qam both", None);
    assert_eq!(world.reads(ONE), NOTHING);
}

#[test]
fn a_session_that_has_ended_is_not_told_of() {
    let world = World::new();
    world.edits(ONE, "README.md");
    world.hook(ONE, "SessionEnd", &json!({}));
    assert_eq!(world.edits(TWO, "README.md"), NOTHING);
    assert_eq!(world.runs(TWO, "echo x >> README.md"), NOTHING);
}

#[test]
fn a_subagent_and_its_parent_are_one_session() {
    let world = World::new();
    let edit = json!({"agent_id": "a1", "tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": world.repo().join("README.md")}, "tool_response": {}});
    assert_eq!(world.calls(ONE, &edit, "echo x >> README.md"), NOTHING);
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    let [before, _] = world.edits(TWO, "README.md");
    assert_tells(before.as_ref(), "README.md", "Fold the paper");
    assert!(world.calls(ONE, &edit, "true")[0].is_some());
    assert_eq!(world.reads(ONE), NOTHING);
}

#[test]
fn a_session_that_another_one_launched_counts_as_that_one() {
    let world = World::new();
    let child = "session-of-one";
    let launched = |command: &mut Command| {
        command.env("CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS", ONE);
    };
    let who = ("claude-code", child);
    world.hook_as(launched, who, "SessionStart", &json!({"source": "startup"}));
    let edit = json!({"tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": world.repo().join("README.md")}, "tool_response": {}});
    let change = || sh_at(&world.repo(), "echo x >> README.md", None);
    world.edits(ONE, "README.md");
    assert_eq!(world.calls_as(launched, who, &edit, change), NOTHING);
    assert_eq!(world.reads(ONE), NOTHING);
}

#[test]
fn an_edit_made_while_the_other_session_only_ran_a_command_is_not_blamed_on_that_command() {
    let world = World::new();
    let tests = shell("run the tests");
    world.hook(TWO, "PreToolUse", &tests);
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    assert_eq!(world.hook(TWO, "PostToolUse", &tests), None);
    assert_eq!(world.reads(ONE), NOTHING);
}

fn assert_may_have(told: Option<&String>, file: &str, request: &str) {
    assert_tells(told, file, request);
    let told = told.unwrap();
    assert!(
        told.contains(&format!("may have changed, and not committed, {file}")),
        "{told}"
    );
}

#[test]
fn a_script_run_while_the_other_sessions_tests_ran_is_told_to_both_and_the_other_only_as_likely() {
    let world = World::new();
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    let tests = shell("run the tests");
    assert_eq!(world.hook(ONE, "PreToolUse", &tests), None);
    let [before, after] = world.runs(TWO, "echo y >> README.md");
    assert_eq!(before, None);
    assert_tells(after.as_ref(), "README.md", "Fold the paper");
    assert!(after.unwrap().contains("checkout has changed"));
    let at_its_end = world.hook(ONE, "PostToolUse", &tests);
    assert_may_have(at_its_end.as_ref(), "README.md", "Staple the paper");
    for session in [TWO, ONE] {
        assert_eq!(world.edits(session, "README.md"), NOTHING);
    }
}

#[test]
fn an_edit_after_a_script_that_ran_beside_the_sessions_own_tests_is_told_before_it() {
    let world = World::new();
    let tests = shell("run the tests");
    assert_eq!(world.hook(TWO, "PreToolUse", &tests), None);
    assert_eq!(world.runs(ONE, "echo x >> README.md"), NOTHING);
    assert_eq!(world.hook(TWO, "PostToolUse", &tests), None);
    assert_eq!(world.reads(ONE), NOTHING, "one change is not two");
    let [before, after] = world.edits(TWO, "README.md");
    assert_may_have(before.as_ref(), "README.md", "Fold the paper");
    assert_eq!(after, None);
    let [before, _] = world.reads(ONE);
    assert_tells(before.as_ref(), "README.md", "Staple the paper");
    assert!(before.unwrap().contains("checkout has changed"));
}

#[test]
fn a_script_of_a_session_that_a_running_call_launched_is_surely_of_that_family_and_told_once() {
    for child_ends in [false, true] {
        let world = World::new();
        let launch = shell("launch another session");
        assert_eq!(world.hook(ONE, "PreToolUse", &launch), None);
        let launched = |command: &mut Command| {
            command.env("CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS", ONE);
        };
        let who = ("claude-code", "session-of-one");
        world.hook_as(launched, who, "SessionStart", &json!({"source": "startup"}));
        let change = || sh_at(&world.repo(), "echo x >> README.md", None);
        assert_eq!(
            world.calls_as(launched, who, &shell("make it so"), change),
            NOTHING
        );
        if child_ends {
            world.hook_as(launched, who, "SessionEnd", &json!({}));
        }
        assert_eq!(world.hook(ONE, "PostToolUse", &launch), None);
        let [before, after] = world.edits(TWO, "README.md");
        assert_tells(before.as_ref(), "README.md", "Fold the paper");
        assert_eq!(before.unwrap().matches("Another session").count(), 1);
        assert_eq!(after, None);
    }
}

#[test]
fn a_later_edit_that_an_amend_did_not_take_is_still_told() {
    for by_script in [false, true] {
        let world = World::new();
        assert_eq!(world.edits(ONE, "README.md"), NOTHING);
        assert_eq!(world.runs(ONE, "git commit -qam mine"), NOTHING);
        assert_eq!(world.edits(ONE, "README.md"), NOTHING);
        assert_eq!(world.runs(ONE, "git commit -q --amend -m better"), NOTHING);
        let [before, after] = if by_script {
            world.runs(TWO, "echo y >> README.md")
        } else {
            world.edits(TWO, "README.md")
        };
        let told = if by_script { after } else { before };
        assert_tells(told.as_ref(), "README.md", "Fold the paper");
    }
}

#[test]
fn an_edit_made_after_staging_is_still_told_when_only_the_staged_version_was_committed() {
    for by_script in [false, true] {
        let world = World::new();
        assert_eq!(world.edits(ONE, "README.md"), NOTHING);
        assert_eq!(world.runs(ONE, "git add README.md"), NOTHING);
        assert_eq!(world.edits(ONE, "README.md"), NOTHING);
        assert_eq!(world.runs(ONE, "git commit -qm staged"), NOTHING);
        let [before, after] = if by_script {
            world.runs(TWO, "echo y >> README.md")
        } else {
            world.edits(TWO, "README.md")
        };
        let told = if by_script { after } else { before };
        assert_tells(told.as_ref(), "README.md", "Fold the paper");
    }
}

#[test]
fn what_a_person_changed_further_and_committed_is_not_told() {
    let world = World::new();
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    sh_at(
        &world.repo(),
        "echo by hand >> README.md; git commit -qam all",
        None,
    );
    assert_eq!(world.runs(TWO, "echo y >> README.md"), NOTHING);
    assert_eq!(world.edits(TWO, "README.md"), NOTHING);
}

#[test]
fn a_committed_file_that_git_checks_out_with_other_line_ends_is_not_told() {
    let world = World::new();
    sh_at(&world.repo(), "git config core.autocrlf true", None);
    let write = json!({"tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": world.repo().join("README.md")}, "tool_response": {}});
    let script = "printf 'one\\r\\ntwo\\r\\n' > README.md";
    assert_eq!(world.calls(ONE, &write, script), NOTHING);
    assert_eq!(world.runs(ONE, "git commit -qam mine"), NOTHING);
    assert_eq!(world.edits(TWO, "README.md"), NOTHING);
}

#[test]
fn a_server_each_session_left_running_hides_no_shared_file_and_is_blamed_for_none() {
    let world = World::new();
    let mut server = shell("serve");
    server["tool_input"]["run_in_background"] = json!(true);
    for session in [ONE, TWO] {
        world.calls(session, &server, "true");
    }
    for _ in 0..2 {
        assert_eq!(world.edits(TWO, "other"), NOTHING);
    }
    assert_eq!(world.edits(ONE, "README.md"), NOTHING);
    let [_, after] = world.runs(TWO, "echo x >> README.md");
    assert_tells(after.as_ref(), "README.md", "Fold the paper");
    assert_tells(
        world.reads(ONE)[0].as_ref(),
        "README.md",
        "Staple the paper",
    );
}

#[test]
fn an_app_that_hears_nothing_before_a_call_is_told_after_it() {
    let world = World::new();
    let who = ("cursor", "session-in-cursor");
    let hook = |event: &str, fields: &Value| {
        let mut fields = fields.clone();
        fields["conversation_id"] = json!(who.1);
        fields["workspace_roots"] = json!([world.repo()]);
        world.hook_as(|_| {}, who, event, &fields)
    };
    hook("sessionStart", &json!({}));
    world.edits(ONE, "README.md");
    let edit = json!({"tool_name": "Write", "tool_use_id": "w", "tool_input": {"file_path": world.repo().join("README.md")}, "tool_output": "{}"});
    assert_eq!(hook("preToolUse", &edit), None);
    sh_at(&world.repo(), "echo x >> README.md", None);
    let after = hook("postToolUse", &edit);
    assert_tells(after.as_ref(), "README.md", "Fold the paper");
}

#[test]
fn what_a_session_was_told_goes_with_its_note() {
    let world = World::new();
    world.edits(ONE, "README.md");
    world.edits(TWO, "README.md");
    let kept =
        |session: &str| world.folder(&format!("state/together/shared/claude-code.{session}.json"));
    let told = std::fs::read_to_string(kept(TWO)).unwrap();
    assert!(told.contains(ONE) && !told.contains("Fold"), "{told}");
    let forgot = world.command(&["forget-note", ONE]).output().unwrap();
    assert!(forgot.status.success(), "{forgot:?}");
    assert!(!kept(ONE).exists());
    assert!(!std::fs::read_to_string(kept(TWO)).unwrap().contains(ONE));
}
