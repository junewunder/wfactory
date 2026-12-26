#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "0a1b2c3d-0000-4000-8000-000000000001";
const TWO: &str = "0a1b2c3d-0000-4000-8000-000000000002";
const THREE: &str = "0a1b2c3d-0000-4000-8000-000000000003";
const PROMPT: &str = "add a private greeting";
const GATE: &str = "make gate";
const SED: &str = "sed -i s/a/b/ src/a.rs";
const PASSED: &str = "the check gate passed. It ran 5s.";
const FAILED: &str = "the check gate failed: exit 1. It ran 5s.";
const RUNNING: &str = "the check gate is still running: it started at 2026-01-01T00:00:00Z";

struct World {
    dir: tempfile::TempDir,
}

struct Session {
    lines: Vec<String>,
}

impl Session {
    fn new() -> Session {
        Session { lines: Vec::new() }.line("user", json!({"message": {"content": PROMPT}}))
    }

    fn line(mut self, kind: &str, fields: Value) -> Session {
        let n = self.lines.len();
        let mut line = json!({
            "type": kind,
            "uuid": format!("line-{n}"),
            "sessionId": "one",
            "timestamp": format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60),
            "entrypoint": "cli",
            "cwd": "/w",
        });
        for (name, value) in fields.as_object().unwrap() {
            line[name] = value.clone();
        }
        self.lines.push(line.to_string());
        self
    }

    fn asks(self, tool: &str, input: &Value) -> Session {
        let id = format!("call-{}", self.lines.len());
        self.line(
            "assistant",
            json!({"message": {"id": id, "model": "a-model", "stop_reason": "tool_use", "content": [
                {"type": "tool_use", "id": id, "name": tool, "input": input}
            ]}}),
        )
    }

    fn told(self, call: usize, said: &str, failed: bool, about: &Value) -> Session {
        self.line(
            "user",
            json!({"message": {"content": [{
                "type": "tool_result", "tool_use_id": format!("call-{call}"),
                "content": said, "is_error": failed
            }]}, "toolUseResult": about}),
        )
    }

    fn answered(self, said: &str, failed: bool, about: &Value) -> Session {
        let call = self.lines.len() - 1;
        self.told(call, said, failed, about)
    }

    fn edits(self, file: &str) -> Session {
        self.asks("Edit", &json!({ "file_path": file }))
            .answered("edited", false, &json!({}))
    }

    fn shell(self, command: &str, exit: i32) -> Session {
        let asked = self.asks("Bash", &json!({ "command": command }));
        match exit {
            0 => asked.answered(
                "out",
                false,
                &json!({"stdout": "out", "interrupted": false}),
            ),
            _ => asked.answered(&format!("Exit code {exit}\nout"), true, &json!("Error")),
        }
    }

    fn run_check(self, said: &str) -> Session {
        self.asks("mcp__wf__run_check", &json!({"check": "gate"}))
            .answered(said, false, &json!([]))
    }

    fn in_the_background(self, command: &str) -> Session {
        self.asks(
            "Bash",
            &json!({"command": command, "run_in_background": true}),
        )
        .answered(
            "running",
            false,
            &json!({"stdout": "", "interrupted": false, "backgroundTaskId": "b1"}),
        )
    }

    fn told_that_it_ended(self, exit: i32) -> Session {
        self.line(
            "user",
            json!({"message": {"content": format!("<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n<summary>Background command \"gate\" completed (exit code {exit})</summary>\n</task-notification>")}}),
        )
    }

    fn stops(self) -> Session {
        self.line(
            "assistant",
            json!({"message": {"id": "last", "model": "a-model", "stop_reason": "end_turn", "content": [
                {"type": "text", "text": "Done."}
            ]}}),
        )
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let mut init = Command::new("git");
        init.args(["init", "-q"]).current_dir(world.dir.path());
        assert!(init.status().unwrap().success());
        std::fs::create_dir_all(world.transcripts()).unwrap();
        world
    }

    fn transcripts(&self) -> PathBuf {
        self.dir.path().join(".claude/projects/-w")
    }

    fn has(&self, id: &str, session: &Session) {
        let text: String = session
            .lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        std::fs::write(self.transcripts().join(format!("{id}.jsonl")), text).unwrap();
    }

    fn checks(&self, more: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(["facts", "checks", "--since", "36500d", "--transcripts"])
            .arg(self.transcripts())
            .args(more)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOME", self.dir.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("T3CODE_HOME")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn report(&self) -> Value {
        serde_json::from_str(&self.checks(&["--json"])).unwrap()
    }

    fn report_of(&self, session: Session) -> Value {
        self.has(ONE, &session.stops());
        self.report()
    }

    fn after_the_last_edit(&self, session: Session) -> Value {
        let report = self.report_of(session);
        let stopped = report["stopped"].as_array().unwrap();
        assert_eq!(stopped.len(), 1, "{report}");
        stopped[0]["after_the_last_edit"].clone()
    }
}

fn is_left_out(report: &Value) -> bool {
    ["stopped", "not_stopped", "unknown"]
        .iter()
        .all(|which| report[which] == json!([]))
}

#[test]
fn only_a_check_that_began_after_the_last_edit_counts_whatever_passed_before() {
    let world = World::new();
    let edited = || Session::new().edits("/w/src/a.rs");
    for (about, session, after) in [
        ("no check", edited(), "unchecked"),
        ("a pass", edited().shell(GATE, 0), "passed"),
        ("a failure", edited().shell(GATE, 2), "failed"),
        (
            "a pass, then an edit",
            edited().shell(GATE, 0).edits("/w/src/a.rs"),
            "unchecked",
        ),
        (
            "a pass wf gave, then an edit",
            edited().run_check(PASSED).edits("/w/src/a.rs"),
            "unchecked",
        ),
        (
            "a failure, then a pass",
            edited().shell(GATE, 2).shell(GATE, 0),
            "passed",
        ),
        (
            "a check through a pipe",
            edited().shell("make gate | tail -5", 0),
            "result_unknown",
        ),
        (
            "an edit from the shell after the check",
            edited().shell(GATE, 0).shell("sed -i s/a/b/ src/a.rs", 0),
            "unchecked",
        ),
        (
            "an edit that failed after the check",
            edited()
                .shell(GATE, 0)
                .asks("Edit", &json!({"file_path": "/w/src/a.rs"}))
                .answered("String to replace not found", true, &json!("Error")),
            "passed",
        ),
        (
            "another command than the check",
            edited().shell("make other", 0),
            "unchecked",
        ),
        (
            "a check that never started",
            edited().run_check("the check gate has not started: no room"),
            "unchecked",
        ),
        (
            "files that already passed",
            edited()
                .run_check("the check gate was not run: it already passed on exactly these files"),
            "passed",
        ),
    ] {
        assert_eq!(world.after_the_last_edit(session), after, "{about}");
    }
}

#[test]
fn a_check_in_a_subshell_leaves_its_log_out_of_the_edits() {
    let session = Session::new()
        .edits("/w/src/a.rs")
        .shell("(cd sub && make gate) > gate.log", 0);
    let report = World::new().report_of(session);
    let stopped = &report["stopped"][0];
    assert_eq!(stopped["edits"], 1, "{report}");
    assert_eq!(stopped["after_the_last_edit"], "result_unknown", "{report}");
}

#[test]
fn an_edit_and_a_check_of_one_command_or_one_reply_keep_their_order() {
    let world = World::new();
    for (command, after) in [
        ("sed -i s/a/b/ src/a.rs && make gate", "passed"),
        ("make gate && sed -i s/a/b/ src/a.rs", "unchecked"),
        ("touch src/a.rs && make gate > gate.log", "passed"),
        ("> src/a.rs; make gate", "passed"),
        (
            "touch src/a.rs; make gate 2>&1 | tee gate.log",
            "result_unknown",
        ),
    ] {
        let session = Session::new().shell(command, 0);
        assert_eq!(world.after_the_last_edit(session), after, "{command}");
    }
    let only_the_check_failed = Session::new().shell("touch src/a.rs; make gate", 2);
    assert_eq!(world.after_the_last_edit(only_the_check_failed), "failed");
    let ran = json!({"stdout": "out", "interrupted": false});
    let at_once = Session::new()
        .asks("Edit", &json!({"file_path": "/w/src/a.rs"}))
        .asks("Bash", &json!({ "command": GATE }))
        .told(1, "edited", false, &json!({}))
        .told(2, "out", false, &ran);
    assert_eq!(world.after_the_last_edit(at_once), "passed");
}

#[test]
fn a_check_still_running_at_the_stop_is_told_apart_from_none() {
    let world = World::new();
    let edited = || Session::new().edits("/w/src/a.rs");
    for (about, session, after) in [
        ("run_check", edited().run_check(RUNNING), "still_running"),
        (
            "in the background",
            edited().in_the_background(GATE),
            "still_running",
        ),
        (
            "ended in the background",
            edited().in_the_background(GATE).told_that_it_ended(0),
            "passed",
        ),
        (
            "ended, but begun before the edit",
            edited()
                .run_check(RUNNING)
                .edits("/w/src/a.rs")
                .run_check(PASSED),
            "unchecked",
        ),
        (
            "ended in the background, but begun before the edit",
            edited()
                .in_the_background(GATE)
                .edits("/w/src/a.rs")
                .told_that_it_ended(0),
            "unchecked",
        ),
    ] {
        assert_eq!(world.after_the_last_edit(session), after, "{about}");
    }
}

#[test]
fn a_file_outside_the_checkout_is_no_edit() {
    let world = World::new();
    let outside = |session: Session| {
        session
            .edits("/tmp/notes.md")
            .edits("/w/../other/a.rs")
            .edits("/w/.git/info/exclude")
            .shell("echo x > /tmp/a.rs", 0)
    };
    let only_outside = world.report_of(outside(Session::new()));
    assert!(is_left_out(&only_outside), "{only_outside}");
    let after_the_check = outside(Session::new().edits("/w/src/a.rs").shell(GATE, 0));
    let report = world.report_of(after_the_check);
    assert_eq!(report["stopped"][0]["after_the_last_edit"], "passed");
    assert_eq!(report["stopped"][0]["edits"], 1);
    let looked = world.report_of(Session::new().shell("ls", 0).shell(GATE, 0));
    assert!(is_left_out(&looked), "{looked}");
}

#[test]
fn what_the_transcript_does_not_settle_is_unknown_and_never_unchecked() {
    let world = World::new();
    let checked = || Session::new().edits("/w/src/a.rs").shell(GATE, 0);
    let sed = json!({ "command": SED });
    let edit = json!({"file_path": "/w/src/a.rs"});
    let mut broken = Session::new().edits("/w/src/a.rs");
    broken.lines.push(String::from("{\"type\": \"assist"));
    for (about, session, why) in [
        ("a broken line", broken, "lines_not_read"),
        (
            "a file with no name in the command",
            checked().shell("echo x > \"$SOMEWHERE\"", 0),
            "may_have_edited",
        ),
        (
            "an edit with no answer",
            checked().asks("Edit", &json!({"file_path": "/w/src/a.rs"})),
            "may_have_edited",
        ),
        (
            "a write from the shell with no answer",
            Session::new().asks("Bash", &sed),
            "may_have_edited",
        ),
        (
            "a write from the shell with no answer after a pass",
            checked().asks("Bash", &sed),
            "may_have_edited",
        ),
        (
            "a write still running in the background",
            checked().in_the_background(SED),
            "may_have_edited",
        ),
        (
            "a write that failed in the background",
            checked().in_the_background(SED).told_that_it_ended(1),
            "may_have_edited",
        ),
        (
            "a write that failed after a pass",
            checked().shell(SED, 2),
            "may_have_edited",
        ),
        (
            "a write that a failed check kept from running",
            Session::new()
                .edits("/w/src/a.rs")
                .shell("make gate && touch src/b.rs", 2),
            "may_have_edited",
        ),
        (
            "no results at all, and no check",
            Session::new().asks("Edit", &edit),
            "may_have_edited",
        ),
        (
            "no results at all, and a check",
            Session::new()
                .asks("Edit", &edit)
                .asks("Bash", &json!({ "command": GATE })),
            "no_edit_settled",
        ),
        (
            "an edit with no answer, then a pass",
            Session::new().asks("Edit", &edit).shell(GATE, 0),
            "no_edit_settled",
        ),
        (
            "a write that failed, then a pass",
            Session::new().shell(SED, 2).shell(GATE, 0),
            "no_edit_settled",
        ),
    ] {
        let report = world.report_of(session);
        assert_eq!(report["unknown"][0]["why"], why, "{about}: {report}");
        assert_eq!(report["after_the_last_edit"]["sessions"], 0, "{about}");
        let words = world.checks(&[]);
        assert!(words.contains("Unknown whether"), "{about}: {words}");
        assert!(!words.contains("Stopped with"), "{about}: {words}");
    }
    let failed_before_a_later_check = checked().shell(SED, 2).shell(GATE, 0);
    assert_eq!(
        world.after_the_last_edit(failed_before_a_later_check),
        "passed"
    );
    let written_in_the_background = Session::new().in_the_background(SED).told_that_it_ended(0);
    assert_eq!(
        world.after_the_last_edit(written_in_the_background),
        "unchecked"
    );
    let settled_by_a_later_check = checked().shell("echo x > \"$SOMEWHERE\"", 0).shell(GATE, 0);
    assert_eq!(
        world.after_the_last_edit(settled_by_a_later_check),
        "passed"
    );
}

#[test]
fn a_session_whose_edits_checks_or_end_wf_does_not_understand_is_unknown_and_in_no_share() {
    let world = World::new();
    let edited = || Session::new().edits("/w/src/a.rs");
    let ends_on_a_new_kind_of_block = edited().line(
        "assistant",
        json!({"message": {"id": "last", "model": "a-model", "stop_reason": "end_turn", "content": [
            {"type": "new-kind"}
        ]}}),
    );
    let result_without_its_call = edited()
        .asks("Bash", &json!({ "command": GATE }))
        .line(
            "user",
            json!({"message": {"content": [{"type": "tool_result", "content": "out"}]}}),
        )
        .stops();
    let call_not_read = Session::new().answered("edited", false, &json!({})).stops();
    for (about, session) in [
        ("its end", ends_on_a_new_kind_of_block),
        ("its checks", result_without_its_call),
        ("its edits", call_not_read),
    ] {
        world.has(ONE, &session);
        let report = world.report();
        assert_eq!(
            report["unknown"][0]["why"], "not_understood",
            "{about}: {report}"
        );
        assert_eq!(report["stopped"], json!([]), "{about}");
        assert_eq!(report["not_stopped"], json!([]), "{about}");
        assert_eq!(report["after_the_last_edit"]["sessions"], 0, "{about}");
        let words = world.checks(&[]);
        assert!(
            words.contains("facts formats says what"),
            "{about}: {words}"
        );
    }
}

#[test]
fn edits_before_the_first_check_and_the_first_failure_are_counted_and_spread_over_sessions() {
    let world = World::new();
    let edits = |session: Session, times: usize| {
        (0..times).fold(session, |session, _| session.edits("/w/src/a.rs"))
    };
    let checked_late = edits(Session::new(), 3).shell(GATE, 0);
    let failed_later = edits(checked_late, 2).shell(GATE, 2).shell(GATE, 0);
    world.has(ONE, &failed_later.stops());
    world.has(TWO, &edits(Session::new(), 1).run_check(FAILED).stops());
    world.has(THREE, &edits(Session::new(), 4).stops());
    let report = world.report();
    let of = |id: &str| {
        let stopped = report["stopped"].as_array().unwrap();
        stopped.iter().find(|one| one["session"] == id).unwrap()
    };
    assert_eq!(of(ONE)["edits_before_the_first_check"], 3);
    assert_eq!(of(ONE)["first_failure"]["edits_before"], 5);
    assert_eq!(of(TWO)["first_failure"]["edits_before"], 1);
    assert_eq!(of(THREE)["edits_before_the_first_check"], Value::Null);
    assert_eq!(of(THREE)["first_failure"], Value::Null);
    assert_eq!(
        report["edits_before_the_first_check"],
        json!({"sessions": 2, "least": 1, "median": 1, "p90": 3, "most": 3})
    );
    assert_eq!(report["edits_before_the_first_failure"]["most"], 5);
    assert_eq!(report["without_a_check"], 1);
}

#[test]
fn a_session_is_split_by_the_part_it_edited_and_each_part_by_its_own_last_edit() {
    let world = World::new();
    let report = world.report_of(
        Session::new()
            .edits("/w/crates/a/src/a.rs")
            .shell(GATE, 0)
            .edits("/w/docs/a.md")
            .edits("/w/README.md")
            .edits("/w/Makefile"),
    );
    let unchecked = |part: &str| report["by_part"][part]["unchecked"].clone();
    assert_eq!(unchecked("crates/**/*.rs"), 0, "{report}");
    for part in ["docs/**/*.md", "*.md", "* without an extension"] {
        assert_eq!(unchecked(part), 1, "{part}: {report}");
    }
}

#[test]
fn a_session_that_has_not_stopped_is_in_no_share() {
    let world = World::new();
    world.has(ONE, &Session::new().edits("/w/src/a.rs"));
    let report = world.report();
    assert_eq!(report["after_the_last_edit"]["sessions"], 0);
    assert_eq!(report["not_stopped"][0]["session"], ONE);
    assert!(world.checks(&[]).contains("still at work"));
}

#[test]
fn the_unchecked_are_named_with_their_share_and_what_it_cannot_tell_and_no_words_of_theirs() {
    let world = World::new();
    world.has(ONE, &Session::new().edits("/w/src/a.rs").stops());
    world.has(
        TWO,
        &Session::new().edits("/w/src/a.rs").shell(GATE, 0).stops(),
    );
    let words = world.checks(&[]);
    assert!(
        words.contains(
            "2 sessions edited and stopped: 1 of them (50%) with the last edit unchecked"
        ),
        "{words}"
    );
    let (_, named) = words
        .split_once("Stopped with the last edit unchecked")
        .unwrap();
    assert!(named.contains(ONE) && !named.contains(TWO), "{words}");
    let as_json = world.checks(&["--json"]);
    for shown in [&words, &as_json] {
        assert!(
            shown.contains("cannot tell whether a check covers the part that was edited"),
            "{shown}"
        );
        assert!(
            !shown.contains(PROMPT) && !shown.contains("a.rs"),
            "{shown}"
        );
        assert!(!shown.contains(GATE), "{shown}");
    }
}
