#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const THREE: &str = "session-three";
const LINK: &str = "Please work on https://github.com/acme/paper/issues/12";
const HELD_FOR_A_MOMENT: Duration = Duration::from_millis(1500);
const HOUR_MS: i64 = 3_600_000;

struct World {
    dir: tempfile::TempDir,
}

fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files_below(&path)),
            false => found.push(path),
        }
    }
    found
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let made = command_in_world("sh", world.dir.path())
            .args(["-ec", "git init -q -b main repo; cd repo; git remote add origin git@github.com:acme/paper.git; echo first > one; git add .; git -c user.name=a -c user.email=a@example.com commit -qm first"])
            .current_dir(world.dir.path())
            .status();
        assert!(made.unwrap().success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> Option<String> {
        self.hook_in(&[], session, event, fields)
    }

    fn hook_in(
        &self,
        env: &[(&str, &str)],
        session: &str,
        event: &str,
        fields: &Value,
    ) -> Option<String> {
        let mut input =
            json!({"session_id": session, "cwd": self.at("repo"), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut command = support::hook_factory(self.dir.path());
        command
            .args(["hook", "claude-code"])
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("XDG_CACHE_HOME", self.at("cache"))
            .env("HOOK_SAME_ISSUE", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("CLAUDE_PID", std::process::id().to_string());
        let mut child = command
            .env_remove("HOOK_HANDLERS")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
            return None;
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let told = answer["hookSpecificOutput"]["additionalContext"].as_str();
        Some(told.unwrap().to_owned())
    }

    fn asked(&self, session: &str, prompt: &str) -> Option<String> {
        self.hook(session, "UserPromptSubmit", &json!({"prompt": prompt}))
    }

    fn writes(&self, session: &str, file: &str) {
        let path = self.at("repo").join(file);
        let call = json!({"tool_name": "Write", "tool_use_id": file, "tool_input": {"file_path": path}, "tool_response": {}});
        self.hook(session, "PreToolUse", &call);
        std::fs::write(&path, format!("{session} wrote {file}")).unwrap();
        self.hook(session, "PostToolUse", &call);
    }

    fn ends(&self, session: &str) {
        self.hook(session, "SessionEnd", &json!({}));
    }

    fn state(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.at("state/state.db")).unwrap()
    }

    fn was_last_heard(&self, session: &str, hours_ago: i64) {
        let changed = self.state().execute(
            "UPDATE opened_session SET seen_at = seen_at - ?2, ended_at = ended_at - ?2 WHERE session = ?1",
            rusqlite::params![session, hours_ago * HOUR_MS],
        );
        assert_eq!(changed.unwrap(), 1);
    }

    fn lost_its_process(&self, session: &str) {
        let changed = self.state().execute(
            "UPDATE opened_session SET process_started = process_started + 1 WHERE session = ?1",
            [session],
        );
        assert_eq!(changed.unwrap(), 1);
    }

    fn where_one_works_on_12() -> World {
        let world = World::new();
        assert_eq!(world.asked(ONE, LINK), None);
        world.writes(ONE, "one");
        world.writes(ONE, "two");
        world.writes(ONE, "two");
        world
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_second_session_asked_to_work_an_issue_hears_of_the_first_which_changed_two_files() {
    let world = World::where_one_works_on_12();
    let told = world.asked(TWO, "Work on #12, please").unwrap();
    let repo = world.at("repo");
    assert_eq!(
        told,
        format!(
            "Another session here was asked about #12 and has changed 2 files since, in {}: claude-code session {ONE}, which is open and last did something less than a minute ago.",
            repo.display()
        )
    );
}

#[test]
fn hooks_of_a_build_that_ran_nothing_before_tell_of_the_others_without_reading_the_whole_program() {
    let world = World::where_one_works_on_12();
    let told = world.asked(TWO, "Work on #12").unwrap();
    assert!(told.contains("has changed 2 files since"), "{told}");
    let whole_reads: i64 = rusqlite::Connection::open(world.at("state/log.db"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM event WHERE name = 'build.hashed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        whole_reads, 0,
        "a hook that opens the state hashed its whole program: on a slow machine that alone takes longer than a hook has, so ask for the running build only where it is used"
    );
    assert!(!world.at("cache/wf/builds").exists());
    let of_a_thread: i64 = world
        .state()
        .query_row("SELECT count(thread) FROM opened_session", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        of_a_thread, 0,
        "start the factory through support::hook_factory: these sessions took the thread that runs the test for their own"
    );
}

#[test]
fn the_sessions_here_are_a_persons_even_when_a_reviewer_in_a_thread_runs_the_tests() {
    const TOLD: &str = "hooks_of_a_build_that_ran_nothing_before_tell_of_the_others_without_reading_the_whole_program";
    let aside = tempfile::tempdir().unwrap();
    let ran = command_in_world(os::executable().unwrap(), aside.path())
        .args(["--exact", TOLD])
        .envs([
            (lane::WF_REVIEW, "1"),
            (lane::WF_UNIT, "1"),
            (lane::WF_ATTEMPT, "1"),
            (lane::WF_EFFECT, "1"),
            (lane::CLAUDE_SESSION_VAR, "reviewer"),
            (lane::T3_THREAD_VAR, "thread-of-the-reviewer"),
        ])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(
        ran.status.success() && said.contains("1 passed"),
        "name what reached the hook in SET_BY_A_SURROUNDING_FACTORY of tests/support/mod.rs: {said}"
    );
}

#[test]
fn a_session_that_only_answered_or_changed_files_before_it_was_asked_brings_nothing() {
    let world = World::new();
    world.writes(ONE, "one");
    world.asked(ONE, "What is #12 about?");
    let read = json!({"tool_name": "Read", "tool_use_id": "r", "tool_input": {"file_path": world.at("repo/one")}, "tool_response": {}});
    world.hook(ONE, "PostToolUse", &read);
    assert_eq!(world.asked(TWO, "Work on #12"), None);
    world.writes(ONE, "two");
    let told = world.asked(TWO, "And #12?").unwrap();
    assert!(told.contains("changed 1 file since"), "{told}");
}

#[test]
fn a_number_of_another_repository_or_another_issue_is_not_the_same_one() {
    let world = World::where_one_works_on_12();
    for prompt in [
        "Work on https://github.com/acme/pens/issues/12",
        "Work on acme/pens#12",
        "Work on #13",
        "Work on 12",
        "<task-notification>\n#12\n</task-notification>",
    ] {
        assert_eq!(world.asked(TWO, prompt), None, "{prompt}");
    }
    world.asked(THREE, "Work on https://github.com/acme/pens/issues/14");
    world.writes(THREE, "three");
    assert_eq!(world.asked(TWO, "Work on #14"), None);
}

#[test]
fn a_session_is_told_of_another_once_and_then_only_of_one_that_joined() {
    let world = World::where_one_works_on_12();
    assert!(world.asked(TWO, "Work on #12").is_some());
    world.writes(ONE, "three");
    assert_eq!(world.asked(TWO, "Is #12 done?"), None);
    assert!(world.asked(THREE, "Work on #12").is_some());
    assert_eq!(world.asked(TWO, "Is #12 done now?"), None);
    world.writes(THREE, "four");
    let told = world.asked(TWO, "And now #12?").unwrap();
    assert!(told.contains(THREE) && !told.contains(ONE), "{told}");
    assert_eq!(world.asked(TWO, LINK), None);
}

#[test]
fn a_session_is_told_only_the_issues_the_other_worked_after_they_were_named() {
    let world = World::where_one_works_on_12();
    world.asked(ONE, "And what is #13?");
    let told = world.asked(TWO, "Do #12 and #13").unwrap();
    assert!(told.contains("asked about #12 and has"), "{told}");
    world.writes(ONE, "three");
    let told = world.asked(THREE, "Do #13 and #12").unwrap();
    assert!(
        told.contains("asked about #12 and #13 and has changed 3 files"),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_session_that_ended_is_told_of_for_a_day_and_an_open_one_for_as_long_as_it_runs() {
    let world = World::where_one_works_on_12();
    world.was_last_heard(ONE, 50);
    let told = world.asked(TWO, "Work on #12").unwrap();
    assert!(told.contains("which is open"), "{told}");
    world.lost_its_process(ONE);
    assert_eq!(world.asked("after-it-was-gone", "Work on #12"), None);

    let world = World::where_one_works_on_12();
    world.ends(ONE);
    world.was_last_heard(ONE, 23);
    let told = world.asked(TWO, "Work on #12").unwrap();
    assert!(told.contains("which has ended"), "{told}");
    world.was_last_heard(ONE, 2);
    assert_eq!(world.asked(THREE, "Work on #12"), None);
}

#[test]
fn a_session_of_a_lane_neither_hears_nor_is_told_of() {
    let world = World::where_one_works_on_12();
    let of_a_unit = [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
    let prompt = json!({"prompt": "Work on #12"});
    let told = world.hook_in(&of_a_unit, TWO, "UserPromptSubmit", &prompt);
    assert_eq!(told, None);
    let named: i64 = world
        .state()
        .query_row("SELECT count(*) FROM issue_named_in_session", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(named, 1);
}

#[test]
fn a_store_another_process_holds_for_a_moment_is_waited_for_and_the_line_is_told() {
    let world = World::where_one_works_on_12();
    let writes = world.state();
    writes.execute_batch("BEGIN IMMEDIATE").unwrap();
    let told = std::thread::scope(|scope| {
        let asked = scope.spawn(|| world.asked(TWO, "Work on #12"));
        std::thread::sleep(HELD_FOR_A_MOMENT);
        writes.execute_batch("COMMIT").unwrap();
        asked.join().unwrap()
    });
    let log = rusqlite::Connection::open(world.at("state/log.db")).unwrap();
    let failed: Option<String> = log
        .query_row(
            "SELECT group_concat(fields) FROM event WHERE name = 'hook.failed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(failed, None);
    assert!(told.unwrap().contains(ONE));
}

#[test]
fn only_the_number_is_kept_and_never_the_message() {
    let world = World::where_one_works_on_12();
    assert!(world.asked(TWO, "marzipan for #12").is_some());
    for file in files_below(&world.at("state")) {
        let kept = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        assert!(!kept.contains("marzipan"), "{}", file.display());
    }
}
