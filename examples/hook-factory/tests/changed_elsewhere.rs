#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;

use serde_json::{Value, json};
use test_services::command_in_world;

const ME: &str = "session-me";
const OTHER: &str = "session-other";
const THIRD: &str = "session-third";
const INTRO: &str = "Files this session read or edited have changed since. Read them again before relying on what they said.";
const BY_OTHER: &str = r#"By session session-other, first asked "Fold the paper""#;
const BY_NOBODY: &str = "By no session, so perhaps by a person";

static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("changed_elsewhere_cache");
    let aside = tempfile::tempdir().unwrap();
    let made = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), aside.path())
        .args(["job", "sweep"])
        .current_dir(aside.path())
        .env("HOME", aside.path())
        .env("WF_STATE_DIR", aside.path().join("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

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

fn shell(id: &str, command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": command}, "tool_response": {}})
}

fn write(id: &str, file: &str) -> Value {
    json!({"tool_name": "Write", "tool_use_id": id, "tool_input": {"file_path": file, "content": "x"}, "tool_response": {}})
}

fn of_a_subagent(mut call: Value) -> Value {
    call["agent_id"] = json!("helper");
    call["agent_type"] = json!("general");
    call
}

fn told(lines: &[&str]) -> String {
    format!("{INTRO} {}", lines.join("\n"))
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        sh(
            &world.repo(),
            "git init -q -b main; echo ignored > .gitignore; for f in one two three; do echo first > $f; done; git add .; git commit -qm first; echo first > ignored; echo first > ../outside",
        );
        let transcripts = world.folder(".claude/projects/a");
        std::fs::create_dir_all(&transcripts).unwrap();
        let typed = json!({"type": "user", "uuid": "u", "sessionId": OTHER, "timestamp": "2026-01-01T00:00:00Z", "message": {"role": "user", "content": "Fold the\npaper"}});
        std::fs::write(
            transcripts.join(format!("{OTHER}.jsonl")),
            typed.to_string(),
        )
        .unwrap();
        world
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> String {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(["hook", "claude-code"])
            .current_dir(self.repo())
            .env("HOME", self.folder(""))
            .env("WF_STATE_DIR", self.folder("state"))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("HOOK_CHANGED_ELSEWHERE", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_PID",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let failures = self.logged("'hook.failed', 'hook.panicked', 'hook.over_time'");
        assert_eq!(failures, [""; 0]);
        if output.stdout.is_empty() {
            return String::new();
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let text = &answer["hookSpecificOutput"]["additionalContext"];
        text.as_str().unwrap().to_owned()
    }

    fn before(&self, session: &str, call: &Value) {
        assert_eq!(self.hook(session, "PreToolUse", call), "");
    }

    fn after(&self, session: &str, call: &Value) -> String {
        self.hook(session, "PostToolUse", call)
    }

    fn reads(&self, session: &str, command: &str) -> String {
        self.after(session, &shell("r", command))
    }

    fn runs(&self, session: &str, script: &str) -> String {
        let call = shell("m", "make it so");
        self.before(session, &call);
        sh(&self.repo(), script);
        self.after(session, &call)
    }

    fn writes(&self, session: &str, file: &str) -> String {
        let call = write("w", file);
        self.before(session, &call);
        sh(&self.repo(), &format!("echo written >> {file}"));
        self.after(session, &call)
    }

    fn leaves_a_server_running(&self, session: &str) {
        let mut serves = shell("s", "make serve");
        serves["tool_input"]["run_in_background"] = json!(true);
        self.before(session, &serves);
        self.after(session, &serves);
    }

    fn by_hand(&self, script: &str) {
        sh(&self.repo(), script);
    }

    fn logged(&self, names: &str) -> Vec<String> {
        let log = self.folder("state/log.db");
        if !log.exists() {
            return Vec::new();
        }
        rusqlite::Connection::open(log)
            .unwrap()
            .prepare(&format!(
                "SELECT name || ' ' || fields FROM event WHERE name IN ({names}) ORDER BY rowid"
            ))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

#[test]
fn a_file_read_with_sed_and_changed_by_another_session_is_named_once_with_its_request() {
    let world = World::new();
    assert_eq!(world.reads(ME, "sed -n 1,5p one"), "");
    assert_eq!(world.runs(OTHER, "echo more >> one; echo more >> two"), "");
    let by_other = told(&[&format!("{BY_OTHER}: one.")]);
    assert_eq!(world.reads(ME, "ls"), by_other);
    assert_eq!(world.reads(ME, "ls"), "");
    world.runs(OTHER, "echo again >> one");
    assert_eq!(world.reads(ME, "ls"), "", "it knows that its copy is old");

    world.reads(ME, "cat one");
    let still_running = shell("w", "make");
    world.before(OTHER, &still_running);
    world.by_hand("echo during >> one");
    assert_eq!(world.reads(ME, "ls"), by_other);
}

#[test]
fn what_a_session_did_itself_brings_nothing() {
    let world = World::new();
    world.reads(ME, "cat one two three ignored ../outside");
    let all = "for f in one two ignored ../outside; do echo formatted > $f; done; rm three";
    assert_eq!(world.runs(ME, all), "");
    assert_eq!(world.runs(ME, "git add -A; git commit -qm mine"), "");
    assert_eq!(world.runs(ME, "git reset -q --hard HEAD~1"), "");
    assert_eq!(world.reads(ME, "ls"), "");

    world.reads(ME, "cat one");
    let of_the_helper = of_a_subagent(shell("h", "make"));
    world.before(ME, &of_the_helper);
    world.by_hand("echo helped >> one");
    assert_eq!(world.after(ME, &of_the_helper), "");
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_file_with_the_content_it_had_brings_nothing_and_an_unmoved_one_is_not_opened() {
    let world = World::new();
    world.reads(ME, "cat one two");
    assert_eq!(world.reads(ME, "ls"), "");
    let looks_at_times_alone = || {
        std::fs::remove_file(world.folder("state/log.db")).unwrap();
        assert_eq!(world.reads(ME, "ls"), "");
        !world.folder("state/log.db").exists()
    };
    assert!(looks_at_times_alone());

    world.by_hand("touch one; echo other > two; echo first > two");
    assert_eq!(world.reads(ME, "ls"), "");
    assert!(looks_at_times_alone(), "it opened them again");

    world.reads(ME, "cat one");
    world.runs(OTHER, "echo x >> one; echo first > one");
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_file_read_again_since_the_change_is_not_named() {
    let world = World::new();
    world.reads(ME, "cat one two");
    world.runs(OTHER, "echo more >> one; echo more >> two");
    assert_eq!(
        world.reads(ME, "cat one"),
        told(&[&format!("{BY_OTHER}: two.")])
    );
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_pull_is_one_line_with_the_count_and_the_sessions_own_files_first() {
    let world = World::new();
    world.by_hand(
        "mkdir many; for n in $(seq 100 399); do echo first > many/$n; done; git add .; git commit -qm many; git clone -q . ../theirs",
    );
    world.runs(ME, "echo mine >> many/390; git commit -qam mine");
    let many: String = (100..400).map(|n| format!("many/{n} ")).collect();
    let reads_many = format!("cat {many} one");
    world.reads(ME, &reads_many);
    let theirs = world.folder("theirs");
    sh(
        &theirs,
        "git pull -q; for f in many/*; do echo theirs >> $f; done; git commit -qam theirs",
    );
    let by_pull = |count: &str| {
        told(&[&format!(
            "By git pull: {count}, among them many/390 (changed by this session too), many/100, many/101, many/102, many/103, many/104, many/105, many/106 and 292 more."
        )])
    };
    world.by_hand("git pull -q ../theirs main");
    assert_eq!(world.reads(ME, "ls"), by_pull("300 files"));
    assert_eq!(world.reads(ME, "ls"), "");

    world.reads(ME, &reads_many);
    sh(
        &theirs,
        "for f in many/*; do echo again >> $f; done; git commit -qam again",
    );
    assert_eq!(
        world.runs(ME, "git pull -q ../theirs main"),
        by_pull("300 files"),
        "who asked for the pull did not write what it brought"
    );
}

#[test]
fn files_of_a_switched_branch_are_not_listed_but_a_merge_there_is() {
    let world = World::new();
    world.by_hand(
        "git switch -qc side; echo side > one; git commit -qam side; git switch -q main; echo main > two; git commit -qam main",
    );
    world.reads(ME, "cat one two three");
    world.by_hand("git switch -q side");
    assert_eq!(world.reads(ME, "ls"), "");
    world.by_hand("git merge -q --no-edit main; echo by hand > three");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&["By git merge: two.", &format!("{BY_NOBODY}: three.")])
    );
}

#[test]
fn after_a_pause_one_message_tells_everything_by_cause() {
    let world = World::new();
    world.runs(ME, "echo mine > new; echo mine >> three");
    world.reads(ME, "cat one two ignored ../outside");
    world.runs(OTHER, "echo more >> one; git commit -qam theirs");
    world.runs(OTHER, "rm two");
    world.runs(THIRD, "echo more >> three");
    world.by_hand("echo by hand >> new; echo x > ignored; echo x > ../outside");
    let outside = world.folder("outside");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&[
            "By session session-third: three (changed by this session too).",
            &format!("{BY_NOBODY}: new (changed by this session too)."),
            &format!("{BY_OTHER}: one, two [deleted]."),
            &format!(
                "By whom cannot be told, since git does not list these: {}, ignored.",
                outside.display()
            ),
        ])
    );
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_change_another_session_made_is_told_though_the_session_then_edits_the_file_itself() {
    let world = World::new();
    world.reads(ME, "cat one");
    world.runs(OTHER, "echo theirs >> one");
    assert_eq!(
        world.runs(ME, "echo mine >> one"),
        told(&[&format!("{BY_OTHER}: one (changed by this session too).")])
    );
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_change_two_sessions_could_have_made_is_told_in_doubt() {
    let world = World::new();
    world.reads(ME, "cat one");
    let long = shell("l", "make");
    world.before(OTHER, &long);
    assert_eq!(
        world.runs(ME, "echo x >> one"),
        told(&[
            "By this session or by session session-other, first asked \"Fold the paper\", whose commands ran at the same time: one."
        ])
    );
}

#[test]
fn a_command_left_running_hides_no_change_a_person_makes() {
    let world = World::new();
    world.reads(ME, "cat one ignored");
    world.leaves_a_server_running(ME);
    world.by_hand("echo by hand >> one; echo output >> ignored");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&["By no other session, so by a person or a command this session left running: one."])
    );
}

#[test]
fn an_agent_hears_of_the_files_it_read_itself() {
    let world = World::new();
    world.reads(ME, "cat one");
    world.after(ME, &of_a_subagent(shell("r", "cat two")));
    world.by_hand("echo x >> one; echo x >> two");
    let by_hand = |file: &str| told(&[&format!("{BY_NOBODY}: {file}.")]);
    assert_eq!(
        world.after(ME, &of_a_subagent(shell("l", "ls"))),
        by_hand("two")
    );
    assert_eq!(world.reads(ME, "ls"), by_hand("one"));
}

#[test]
fn what_a_session_knew_is_forgotten_with_its_note() {
    let world = World::new();
    world.reads(ME, "cat one");
    let known = world.folder("state/together/known/claude-code.session-me.json");
    assert!(known.exists());
    let forgets = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), world.dir.path())
        .args(["forget-note", ME])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", world.folder("state"))
        .output()
        .unwrap();
    assert!(forgets.status.success(), "{forgets:?}");
    assert!(!known.exists());
}

#[test]
fn a_write_outside_the_repository_hides_no_change_made_in_it() {
    let world = World::new();
    world.reads(ME, "cat one two ../outside");
    let notes = world.folder("notes.md");
    let notes = notes.to_str().unwrap();
    world.by_hand("echo by hand >> one");
    assert_eq!(
        world.writes(ME, notes),
        told(&[&format!("{BY_NOBODY}: one.")])
    );

    let still_running = shell("l", "make");
    world.before(OTHER, &still_running);
    world.by_hand("echo during >> two");
    assert_eq!(
        world.writes(ME, notes),
        told(&[&format!("{BY_OTHER}: two.")])
    );
    world.after(OTHER, &still_running);

    let outside = world.folder("outside");
    assert_eq!(world.writes(ME, outside.to_str().unwrap()), "");
    world.by_hand("echo by hand >> ../notes.md");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&[&format!(
            "By whom cannot be told, since git does not list these: {notes}."
        )])
    );
}

#[test]
fn a_command_run_from_outside_git_leaves_a_change_in_doubt() {
    let world = World::new();
    let mut call = shell("m", "make it so");
    call["cwd"] = json!(world.folder(""));
    world.reads(ME, "cat one two");
    world.by_hand("echo by hand >> one");
    world.before(ME, &call);
    assert_eq!(
        world.after(ME, &call),
        told(&[
            "By no other session, so by a person or the command this session just ran: repo/one."
        ])
    );
    world.by_hand("echo new >> two; git commit -qam new");
    world.reads(ME, "cat two");
    world.by_hand("git reset -q --hard HEAD~1");
    world.before(ME, &call);
    assert_eq!(world.after(ME, &call), told(&["By git reset: repo/two."]));
}

#[test]
fn what_a_session_did_itself_brings_nothing_while_another_left_a_command_running() {
    let world = World::new();
    world.reads(ME, "cat one ignored");
    world.leaves_a_server_running(OTHER);
    assert_eq!(world.writes(ME, "one"), "");
    assert_eq!(world.runs(ME, "echo x >> one; echo x >> ignored"), "");
    let of_the_helper = of_a_subagent(shell("h", "make"));
    world.before(ME, &of_the_helper);
    world.by_hand("echo helped >> one");
    world.after(ME, &of_the_helper);
    assert_eq!(world.reads(ME, "ls"), "");

    assert_eq!(world.writes(ME, "two"), "");
    assert_eq!(world.runs(ME, "echo x >> three"), "");
    world.by_hand("echo x >> two; echo x >> three");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&[
            "Perhaps by session session-other, first asked \"Fold the paper\": three, two (changed by this session too)."
        ]),
        "it knew what it had written without reading it"
    );
}

#[test]
fn an_edit_is_the_sessions_own_though_a_command_of_another_ran_meanwhile() {
    let world = World::new();
    world.reads(ME, "cat one");
    world.before(OTHER, &shell("l", "make"));
    assert_eq!(world.writes(ME, "one"), "");
    assert_eq!(world.reads(ME, "ls"), "");
}

#[test]
fn a_move_of_git_is_not_blamed_for_what_was_done_to_its_files_afterwards() {
    let world = World::new();
    world.by_hand(
        "git switch -qc side; for f in one two three; do echo side > $f; done; git commit -qam side; git switch -q main",
    );
    let by_hand = |files: &str| told(&[&format!("{BY_NOBODY}: {files}.")]);
    world.reads(ME, "cat one two three");
    world.by_hand(
        "git switch -q side; echo by hand >> one; echo by hand >> two; git commit -qm two two",
    );
    assert_eq!(world.reads(ME, "ls"), by_hand("one, two"));

    world.by_hand("git checkout -q one; git switch -q main");
    world.reads(ME, "cat one two three");
    world.by_hand("git merge -q --no-edit side; echo by hand >> one");
    assert_eq!(
        world.reads(ME, "ls"),
        told(&["By git merge: three, two.", &format!("{BY_NOBODY}: one.")])
    );
}

#[test]
fn a_file_changed_while_the_command_that_read_it_ran_on_is_told() {
    let world = World::new();
    let reads_and_runs_on = shell("t", "sed -n 1,80p one two; make");
    let in_doubt = |file: &str| {
        told(&[&format!(
            "By this session or by session session-other, first asked \"Fold the paper\", whose commands ran at the same time: {file}."
        )])
    };
    for (file, was) in [("one", "not known"), ("two", "known"), ("one", "outdated")] {
        world.before(ME, &reads_and_runs_on);
        world.runs(OTHER, &format!("echo theirs >> {file}"));
        assert_eq!(world.after(ME, &reads_and_runs_on), in_doubt(file), "{was}");
        assert_eq!(world.reads(ME, "ls"), "", "{was}");
    }

    world.reads(ME, "cat one two");
    world.runs(OTHER, "echo before >> one");
    world.before(ME, &reads_and_runs_on);
    world.by_hand("echo formatted >> one; echo formatted >> two");
    assert_eq!(world.after(ME, &reads_and_runs_on), "");

    world.runs(
        ME,
        "git commit -qam all; git switch -qc side; echo side >> one; git commit -qam side; git switch -q main",
    );
    world.before(ME, &reads_and_runs_on);
    world.by_hand("git merge -q side");
    assert_eq!(
        world.after(ME, &reads_and_runs_on),
        told(&["By git merge: one (changed by this session too)."])
    );
}

#[test]
fn a_file_the_command_read_after_it_changed_is_not_named_and_a_later_change_is() {
    let world = World::new();
    let later_is_told = |command: &str| {
        world.runs(OTHER, "echo later >> one");
        assert_eq!(
            world.reads(ME, "ls"),
            told(&[&format!("{BY_OTHER}: one.")]),
            "{command}"
        );
        world.by_hand("git commit -qam later");
        world.runs(THIRD, "true");
    };
    for known_before in [false, true] {
        if known_before {
            world.reads(ME, "cat one");
        }
        let makes_first = shell("t", "make; cat one");
        world.before(ME, &makes_first);
        world.runs(OTHER, "echo theirs >> one");
        assert_eq!(world.after(ME, &makes_first), "", "{known_before}");
        later_is_told("make; cat one");
    }
    for (nth, command) in [
        "git pull && cat one",
        "git merge side && sed -n 1,80p one",
        "git pull && cat one && make",
    ]
    .into_iter()
    .enumerate()
    {
        world.by_hand(&format!(
            "git switch -qC side; echo {nth} >> one; git commit -qam side; git switch -q main"
        ));
        let brings = if command.contains("pull") {
            "git pull -q . side"
        } else {
            "git merge -q side"
        };
        world.reads(ME, "cat one");
        let call = shell("t", command);
        world.before(ME, &call);
        world.by_hand(brings);
        assert_eq!(world.after(ME, &call), "", "{command}");
        assert_eq!(world.reads(ME, "ls"), "", "{command}");
        later_is_told(command);
    }
}

#[test]
fn a_change_of_another_session_is_told_after_an_own_one_though_both_left_a_server_running() {
    let edits: [fn(&World) -> String; 2] = [
        |world| world.runs(ME, "echo mine >> one"),
        |world| world.writes(ME, "one"),
    ];
    for edits_it in edits {
        let world = World::new();
        world.leaves_a_server_running(ME);
        world.leaves_a_server_running(OTHER);
        world.reads(ME, "cat one");
        world.runs(OTHER, "echo theirs >> one");
        assert_eq!(
            edits_it(&world),
            told(&[
                "By this session or by session session-other, first asked \"Fold the paper\", whose commands ran at the same time: one (changed by this session too)."
            ])
        );
        assert_eq!(world.reads(ME, "ls"), "");
    }
}
