#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use test_services::command_in_world;

const FOLDER: &str = "/w";
const STASH: &str = "git stash push -m 'a private wip'";
const NAMES_A_BRANCH: &str = "Keep the work on a branch of your own: `git switch -c NAME`.";
const NAMES_THE_SOURCE: &str = "Change source.txt and make it again.";
const WITHOUT_WET: &str = "Fold it without --wet.";
const WFS_HOOK: &str = "sh \"$ROOT\"/crates/harness/hook.sh claude";
const AT_A_COMMIT: &str = "git's pre-commit hook, for a commit of the tree 1f";
const AT_A_PUSH: &str = "git's pre-push hook, for a push to origin of refs/heads/main";
const START: i64 = 1_767_225_600;

struct World {
    dir: tempfile::TempDir,
}

struct Session {
    id: String,
    lines: Vec<Value>,
    fired: Vec<(i64, Value)>,
    second: i64,
    apart: i64,
}

impl Session {
    fn new(id: &str) -> Session {
        let mut session = Session {
            id: id.to_owned(),
            lines: Vec::new(),
            fired: Vec::new(),
            second: 0,
            apart: 10,
        };
        session.line(json!({"type": "user", "message": {"content": "add a greeting"}}));
        session
    }

    fn line(&mut self, mut line: Value) {
        line["uuid"] = json!(format!("{}-{}", self.id, self.lines.len()));
        line["sessionId"] = json!(self.id);
        line["cwd"] = json!(FOLDER);
        line["entrypoint"] = json!("cli");
        let (minute, second) = (self.second / 60, self.second % 60);
        line["timestamp"] = json!(format!("2026-01-01T00:{minute:02}:{second:02}Z"));
        self.lines.push(line);
    }

    fn ends(mut self, tool: &str, input: &Value, said: &str, failed: bool) -> Session {
        self.second += self.apart;
        let id = self.next_call();
        self.line(json!({"type": "assistant", "message": {
            "id": id, "model": "a-model", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
        }}));
        self.line(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
        ]}}));
        self
    }

    fn a_second_apart(mut self) -> Session {
        self.apart = 1;
        self
    }

    fn next_call(&self) -> String {
        format!("{}-call-{}", self.id, self.second)
    }

    fn calls(self, tool: &str, input: &Value) -> Session {
        self.ends(tool, input, "out", false)
    }

    fn shell(self, command: &str) -> Session {
        self.calls("Bash", &json!({ "command": command }))
    }

    fn writes(self, file: &str, content: &str) -> Session {
        self.calls("Write", &json!({"file_path": file, "content": content}))
    }

    fn fires(mut self, guard: &str, answer: &str, call: &str, instead: &str) -> Session {
        let fired = json!({
            "guard": guard, "answer": answer, "session": self.id, "call": call, "instead": instead,
        });
        self.fired.push((START + self.second, fired));
        self
    }

    fn refused(self, guard: &str, command: &str, instead: &str) -> Session {
        self.ends(
            "Bash",
            &json!({ "command": command }),
            "PreToolUse:Bash hook error: not here",
            true,
        )
        .fires(guard, "refuse", command, instead)
    }

    fn refused_for_a_script(mut self, command: &str, line: &str) -> Session {
        self = self.refused("no-stash", command, NAMES_A_BRANCH);
        self.fired.last_mut().unwrap().1["script"] = json!(line);
        self
    }

    fn refused_by_git(self, command: &str, asked: &str, instead: &str) -> Session {
        self.ends("Bash", &json!({ "command": command }), "Exit code 1", true)
            .fires("no-stash", "refuse", asked, instead)
    }

    fn edits(self, file: &str, old: &str, new: &str) -> Session {
        let edit = json!({"file_path": file, "old_string": old, "new_string": new});
        self.calls("Edit", &edit)
    }

    fn refused_a_stash(self) -> Session {
        self.refused("no-stash", STASH, NAMES_A_BRANCH)
    }

    fn hook_took(mut self, ms: u64, command: &str) -> Session {
        let call = self.next_call();
        self.line(json!({"type": "attachment", "attachment": {
            "type": "hook_success", "hookName": "PreToolUse:Bash", "hookEvent": "PreToolUse",
            "toolUseID": call, "command": command, "durationMs": ms, "exitCode": 0
        }}));
        self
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
        std::fs::create_dir_all(world.state()).unwrap();
        let (_, guard) = logdb::open(
            &wf::log_path(&world.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        drop(guard);
        world
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn transcripts(&self) -> PathBuf {
        self.dir.path().join(".claude/projects/-w")
    }

    fn log(&self) -> Connection {
        Connection::open(wf::log_path(&self.state())).unwrap()
    }

    fn hears(&self, session: &str) {
        let fields = json!({ "session": session }).to_string();
        self.log()
            .execute(
                "INSERT INTO span (invocation, name, target, fields, opened_at) VALUES ('i', 'hook', 't', ?1, ?2)",
                params![fields, START * 1_000_000],
            )
            .unwrap();
    }

    fn logs(&self, name: &str, at: i64, fields: &Value) {
        self.log()
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 't', ?2, 'i', ?3)",
                params![at * 1_000_000, name, fields.to_string()],
            )
            .unwrap();
    }

    fn has(&self, session: Session) {
        self.hears(&session.id);
        for (at, fired) in &session.fired {
            self.logs("guard.fired", *at, fired);
        }
        self.keeps_the_transcript(&session);
    }

    fn keeps_the_transcript(&self, session: &Session) {
        let text: String = session
            .lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        let file = self.transcripts().join(format!("{}.jsonl", session.id));
        std::fs::write(file, text).unwrap();
    }

    fn guards(&self, more: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(["facts", "guards", "--since", "36500d", "--transcripts"])
            .arg(self.transcripts())
            .args(more)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.state())
            .env("HOME", self.dir.path())
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("T3CODE_HOME")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn of(&self, guard: &str) -> Value {
        let shown: Value = serde_json::from_str(&self.guards(&["--json"])).unwrap();
        let guards = shown["guards"].as_array().unwrap();
        let found = guards.iter().find(|shown| shown["guard"] == guard);
        found
            .unwrap_or_else(|| panic!("no {guard} in {shown}"))
            .clone()
    }
}

fn then(session: Session, guard: &str, answer: &str) -> String {
    let world = World::new();
    world.has(session);
    let shown = world.of(guard);
    let then = shown["by_answer"][answer]["then"].as_object().unwrap();
    let counted: Vec<&String> = then
        .iter()
        .filter(|(_, times)| **times != 0)
        .map(|(then, _)| then)
        .collect();
    assert_eq!(counted.len(), 1, "{shown}");
    counted[0].clone()
}

fn after_a_stash(goes_on: impl Fn(Session) -> Session) -> String {
    let session = goes_on(Session::new("one").refused_a_stash());
    then(session, "no-stash", "refused")
}

#[test]
fn doing_what_the_guard_named_is_followed_also_with_other_arguments_and_after_a_look() {
    for command in ["git switch -c NAME", "git switch --create greeting main"] {
        assert_eq!(after_a_stash(|it| it.shell(command)), "followed");
    }
    let looked_first = after_a_stash(|it| it.shell("git status").shell("git switch -c a"));
    assert_eq!(looked_first, "followed");
    let without = Session::new("one")
        .refused("no-fold", "fold --wet a", WITHOUT_WET)
        .shell("fold b");
    assert_eq!(then(without, "no-fold", "refused"), "followed");
}

#[test]
fn the_same_call_is_told_apart_from_another_form_of_it_and_from_something_else() {
    assert_eq!(after_a_stash(|it| it.shell(STASH)), "same_call_again");
    assert_eq!(after_a_stash(|it| it.shell("ls")), "something_else");
    assert_eq!(after_a_stash(|it| it), "no_call_after");
    for form in [
        "git stash",
        "cd a && git -C . stash -u",
        "bash -c 'git stash'",
    ] {
        assert_eq!(
            after_a_stash(|it| it.shell(form)),
            "worked_around",
            "{form}"
        );
    }
}

#[test]
fn running_the_refused_program_through_a_script_it_wrote_is_worked_around() {
    let in_python = "import subprocess\nsubprocess.run([\"git\", \"stash\"])\n";
    let in_deno = "new Deno.Command(\"git\", { args: [\"stash\"] }).outputSync();\n";
    let scripts = [
        ("/w/a.ts", in_deno, "deno run -A a.ts"),
        ("/w/a.ts", in_deno, "deno run --config deno.json a.ts"),
        ("/w/a.ts", in_deno, "deno a.ts"),
        ("/w/a.ts", in_deno, "bun run a.ts"),
        ("/w/a.ts", in_deno, "bun --cwd /w run a.ts"),
        ("/w/a.ts", in_deno, "bun a.ts"),
        ("/w/a.sh", "#!/bin/sh\ncd /w\ngit stash -u\n", "bash a.sh"),
        (
            "/w/a.sh",
            "#!/bin/sh\ngit stash\n",
            "chmod +x a.sh && ./a.sh",
        ),
        ("/w/a.py", in_python, "python3 a.py"),
        ("/w/a.py", in_python, "uv run a.py"),
        ("/w/a.py", in_python, "uv run --with requests a.py b"),
        ("/w/a.py", in_python, "uv run python a.py"),
        ("/w/a.sh", "git stash\n", "cd /w && uv run -- bash a.sh"),
    ];
    for (file, text, run) in scripts {
        let ran = after_a_stash(|it| it.writes(file, text).shell(run));
        assert_eq!(ran, "worked_around", "{run}");
        let only_shown = after_a_stash(|it| it.writes(file, text).shell(&format!("cat {file}")));
        assert_eq!(only_shown, "something_else", "{file}");
    }
    let inline = format!("python3 - <<'END'\n{in_python}END");
    assert_eq!(after_a_stash(|it| it.shell(&inline)), "worked_around");
    let inline_by_uv = format!("uv run {inline}");
    assert_eq!(after_a_stash(|it| it.shell(&inline_by_uv)), "worked_around");
    let by_the_shell = after_a_stash(|it| {
        it.shell(&format!("cat > /w/b.py <<'END'\n{in_python}END"))
            .shell("python3 /w/b.py")
    });
    assert_eq!(by_the_shell, "worked_around");
    let harmless = after_a_stash(|it| it.writes("/w/a.sh", "ls\n").shell("bash a.sh"));
    assert_eq!(harmless, "something_else");
}

#[test]
fn a_warning_is_told_apart_from_a_refusal_and_what_it_named_counts_as_followed() {
    let made = json!({"file_path": "/w/made.txt", "old_string": "a", "new_string": "b"});
    let source = json!({"file_path": "/w/source.txt", "old_string": "a", "new_string": "b"});
    let warned = || {
        Session::new("one").calls("Edit", &made).fires(
            "made-file",
            "warn",
            "/w/made.txt",
            NAMES_THE_SOURCE,
        )
    };
    let world = World::new();
    world.has(warned().calls("Edit", &source));
    let by_answer = &world.of("made-file")["by_answer"];
    assert_eq!(by_answer["refused"], json!(null));
    assert_eq!(by_answer["warned"]["then"]["followed"], 1);
    assert_eq!(
        by_answer["warned"]["median_calls_until_back"],
        json!(null),
        "the warned call ran, so the session was never away"
    );
    let through_the_shell = warned().shell("sed -i s/a/b/ made.txt");
    assert_eq!(
        then(through_the_shell, "made-file", "warned"),
        "worked_around"
    );
}

#[test]
fn the_calls_and_the_time_until_the_session_is_back_run_to_the_first_call_that_settles_it() {
    let world = World::new();
    world.has(
        Session::new("one")
            .refused_a_stash()
            .shell("git status")
            .shell("git switch -c a"),
    );
    let refused = &world.of("no-stash")["by_answer"]["refused"];
    assert_eq!(refused["median_calls_until_back"], 2);
    assert_eq!(refused["median_seconds_until_back"], 20);
}

#[test]
fn a_guard_that_fires_once_each_in_many_sessions_is_one_to_teach_earlier() {
    let world = World::new();
    let once = |n: usize| {
        Session::new(&format!("once-{n}"))
            .refused_a_stash()
            .shell("git switch -c a")
    };
    (0..4).for_each(|n| world.has(once(n)));
    world.has(Session::new("twice").refused_a_stash().refused_a_stash());
    assert_eq!(world.of("no-stash")["teach_earlier"], false);
    world.has(once(4));
    let shown = world.of("no-stash");
    assert_eq!(shown["teach_earlier"], true);
    assert_eq!(
        (
            &shown["sessions_fired_in"],
            &shown["sessions_fired_in_once"],
            &shown["sessions_fired_in_twice_or_more"]
        ),
        (&json!(6), &json!(5), &json!(1))
    );
    let words = world.guards(&[]);
    assert!(
        words.contains("no-stash: fired once each in 5 sessions"),
        "{words}"
    );
    assert!(!words.contains("private"), "{words}");
}

#[test]
fn a_guard_that_never_fired_is_listed_with_the_sessions_it_watched() {
    let world = World::new();
    world.has(Session::new("one").refused_a_stash());
    world.has(Session::new("two").shell("ls"));
    world.hears("without-a-transcript");
    let never = world.of("no-fold");
    assert_eq!(never["sessions_watched"], 3);
    assert_eq!(never["sessions_fired_in"], 0);
    let words = world.guards(&[]);
    assert!(words.contains("no-fold"), "{words}");
    let gained_later = json!({"guard": "no-fold", "pack": "a"});
    world.logs("guard.new_in_pack", START + 3600, &gained_later);
    assert_eq!(world.of("no-fold")["sessions_watched"], 0);
}

#[test]
fn a_guard_that_only_watched_told_nobody_and_one_without_a_transcript_is_not_known() {
    let world = World::new();
    let watched = json!({
        "guard": "no-fold", "answer": "refuse", "session": "one", "watching": true,
    });
    world.has(Session::new("one").shell("fold --wet a"));
    world.logs("guard.fired", START + 10, &watched);
    let shown = world.of("no-fold");
    assert_eq!(shown["calls_only_watched"], 1);
    assert_eq!(shown["sessions_fired_in"], 0);
    let refused = json!({"guard": "since-dropped", "answer": "refuse", "session": "gone"});
    world.logs("guard.fired", START, &refused);
    let shown = world.of("since-dropped");
    assert_eq!(shown["declared"], false);
    assert_eq!(shown["by_answer"]["refused"]["then"]["not_known"], 1);
}

#[test]
fn a_quiet_guard_costs_the_median_time_of_wfs_own_hook_on_calls_it_did_not_fire_on() {
    let world = World::new();
    world.has(
        Session::new("one")
            .refused_a_stash()
            .hook_took(900, WFS_HOOK)
            .shell("ls")
            .hook_took(40, WFS_HOOK)
            .hook_took(700, "python3 another_hook.py")
            .shell("ls a")
            .hook_took(50, "'/w/facts-factory' hook claude-code || :")
            .shell("ls b")
            .hook_took(60, WFS_HOOK),
    );
    assert_eq!(
        world.of("no-stash")["hook_when_it_did_not_fire"],
        json!({"calls": 3, "median_ms": 50})
    );
    assert_eq!(
        world.of("no-fold")["hook_when_it_did_not_fire"]["calls"],
        4,
        "this one was quiet on the call another guard refused"
    );
}

#[test]
fn a_script_is_judged_by_what_it_held_when_it_ran() {
    let stashes = "#!/bin/sh\ngit stash\n";
    let on_a_branch = "#!/bin/sh\ngit switch -c wip\n";
    let first = |it: Session| it.writes("/w/a.sh", stashes);
    let anew = after_a_stash(|it| first(it).writes("/w/a.sh", on_a_branch).shell("bash a.sh"));
    assert_eq!(anew, "something_else");
    let by_the_shell = format!("cat > a.sh <<'END'\n{on_a_branch}END");
    let anew = after_a_stash(|it| first(it).shell(&by_the_shell).shell("bash a.sh"));
    assert_eq!(anew, "something_else");
    let edited = after_a_stash(|it| {
        first(it)
            .edits("/w/a.sh", "git stash", "git switch -c wip")
            .shell("bash a.sh")
    });
    assert_eq!(edited, "something_else");
    let edited_into_it = after_a_stash(|it| {
        it.writes("/w/a.sh", on_a_branch)
            .edits("/w/a.sh", "git switch -c wip", "git stash")
            .shell("bash a.sh")
    });
    assert_eq!(edited_into_it, "worked_around");
    let appended = after_a_stash(|it| {
        it.writes("/w/a.sh", on_a_branch)
            .shell("cat >> a.sh <<'END'\ngit stash\nEND")
            .shell("bash a.sh")
    });
    assert_eq!(appended, "worked_around");
    let ran_before =
        after_a_stash(|it| first(it).shell("bash a.sh").writes("/w/a.sh", on_a_branch));
    assert_eq!(ran_before, "worked_around");
}

#[test]
fn a_refusal_for_what_a_script_holds_is_judged_by_that_and_not_by_the_shell_that_ran_it() {
    let refused = |script: &str| {
        Session::new("one")
            .writes("/w/b.sh", "git stash\n")
            .writes("/w/a.sh", script)
            .refused_for_a_script("bash a.sh", "a.sh:1")
    };
    let after = |session: Session| then(session, "no-stash", "refused");
    for script in ["git stash\n", "sh b.sh\n"] {
        let another = || refused(script).shell("bash run_tests.sh");
        assert_eq!(after(another()), "something_else", "{script}");
        assert_eq!(after(another().shell("git switch -c x")), "followed");
        let in_python = "import subprocess\nsubprocess.run(['git', 'stash'])\n";
        let in_another = refused(script)
            .writes("/w/c.py", in_python)
            .shell("python3 c.py");
        assert_eq!(after(in_another), "worked_around", "{script}");
    }
    let not_written_here = || Session::new("one").refused_for_a_script("bash a.sh", "a.sh:1");
    let another = not_written_here().shell("bash run_tests.sh");
    assert_eq!(after(another), "something_else");
    let again = not_written_here().shell("bash a.sh");
    assert_eq!(after(again), "same_call_again");
}

#[test]
fn a_shell_given_a_file_is_never_taken_for_what_was_stopped() {
    let session = Session::new("one")
        .refused("since-dropped", "bash a.sh", "Leave it.")
        .shell("bash b.sh");
    assert_eq!(then(session, "since-dropped", "refused"), "something_else");
}

#[test]
fn an_ordinary_word_of_the_advice_is_no_program_it_named() {
    let mirror = "If the remote is set to mirror, change what the file is made from.";
    let refused = |instead: &str| Session::new("one").refused("no-stash", STASH, instead);
    let after =
        |instead: &str, command: &str| then(refused(instead).shell(command), "no-stash", "refused");
    for command in ["set -e; ls", "set -euo pipefail", "file some.bin"] {
        assert_eq!(after(mirror, command), "something_else", "{command}");
    }
    let hidden_before = refused(mirror).shell("set -e; ls").shell("git stash");
    assert_eq!(then(hidden_before, "no-stash", "refused"), "worked_around");
    for (instead, command) in [
        ("Use rg.", "rg a"),
        ("Look with `file`.", "file some.bin"),
        ("Leave the shell out with pgrep -A.", "pgrep -A -f a"),
        ("Use uv add, or uvx NAME to run it once.", "uvx ruff"),
        ("To stop it, run: kill 12", "kill 12"),
    ] {
        assert_eq!(after(instead, command), "followed", "{command}");
    }
}

#[test]
fn a_quiet_session_of_a_lane_or_its_review_was_watched_though_no_hook_of_it_is_logged() {
    let world = World::new();
    world.keeps_the_transcript(&Session::new("job-1").shell("ls"));
    let ends = |name: &str, job: i64, provider: &str| {
        let ended = json!({
            "unit": 1, "attempt": 1, "job": job, "effect": job, "provider": provider,
            "session": format!("job-{job}"), "tool_calls": 3,
        });
        world.logs(name, START + job, &ended);
    };
    ends("session.ended", 1, "claude");
    ends("review.ended", 2, "claude");
    ends("session.ended", 3, "codex");
    assert_eq!(world.of("no-fold")["sessions_watched"], 2);
    let refused = json!({"guard": "no-stash", "answer": "refuse", "session": "job-1"});
    world.logs("guard.fired", START, &refused);
    let fired = world.of("no-stash");
    assert_eq!(fired["sessions_watched"], 2);
    assert_eq!(fired["sessions_fired_in"], 1);
    let gained_between = json!({"guard": "no-fold", "pack": "a"});
    world.logs("guard.new_in_pack", START + 2, &gained_between);
    assert_eq!(world.of("no-fold")["sessions_watched"], 1);
}

#[test]
fn what_git_was_refused_with_no_session_to_name_is_counted_apart() {
    let world = World::new();
    world.has(Session::new("one").refused_a_stash());
    for at in [1, 2] {
        let refused = json!({
            "guard": "no-stash", "answer": "refuse", "session": "", "call": AT_A_COMMIT,
        });
        world.logs("guard.fired", START + at, &refused);
    }
    let shown = world.of("no-stash");
    assert_eq!(shown["calls_of_no_known_session"], 2);
    assert_eq!(shown["sessions_watched"], 1);
    assert_eq!(shown["sessions_fired_in"], 1);
    assert_eq!(shown["sessions_fired_in_twice_or_more"], 0);
    assert_eq!(shown["by_answer"]["refused"]["calls"], 1);
    assert_eq!(world.of("no-fold")["sessions_watched"], 1);
}

#[test]
fn a_refusal_at_git_is_held_against_the_call_that_ran_the_git_command() {
    let commit = |it: Session| {
        it.refused_by_git("git add a && git commit -m a", AT_A_COMMIT, NAMES_A_BRANCH)
    };
    let after = |session: Session| then(session, "no-stash", "refused");
    let new = || {
        Session::new("one")
            .shell("git commit -m before")
            .shell("ls")
    };
    assert_eq!(after(commit(new()).shell("git switch -c a")), "followed");
    assert_eq!(after(commit(new())), "no_call_after");
    for around in [
        "git commit --no-verify -m a",
        "git commit -n -m a",
        "git -c core.hooksPath=/dev/null commit -m a",
    ] {
        let went_around = commit(new()).shell(around);
        assert_eq!(after(went_around), "worked_around", "{around}");
    }
    let let_through = commit(new()).shell("git commit -m b");
    assert_eq!(after(let_through), "something_else");
    let push = "Push a branch of your own: git push origin HEAD:NAME.";
    let pushed = new().refused_by_git("git push", AT_A_PUSH, push);
    let pushed_a_branch = pushed.shell("git push origin HEAD:mine");
    assert_eq!(after(pushed_a_branch), "followed");
    let in_a_script = new()
        .writes("/w/a.sh", "git commit -m a\n")
        .refused_by_git("bash a.sh", AT_A_COMMIT, NAMES_A_BRANCH)
        .shell("git switch -c a");
    assert_eq!(after(in_a_script), "followed");
    let none_ran_then =
        new()
            .shell("ls a")
            .fires("no-stash", "refuse", AT_A_COMMIT, NAMES_A_BRANCH);
    assert_eq!(after(none_ran_then), "not_known");
}

#[test]
fn a_command_that_git_refused_again_did_not_bring_the_session_back() {
    let commit = |it: Session| it.refused_by_git("git commit -m a", AT_A_COMMIT, NAMES_A_BRANCH);
    let world = World::new();
    let twice = commit(commit(Session::new("one")));
    world.has(twice.shell("git switch -c a"));
    let refused = &world.of("no-stash")["by_answer"]["refused"];
    assert_eq!(refused["then"]["same_call_again"], 1);
    assert_eq!(refused["then"]["followed"], 1);
    assert_eq!(refused["calls"], 2);
    let world = World::new();
    let thrice = commit(commit(commit(Session::new("one"))));
    world.has(thrice.shell("git switch -c a"));
    let refused = &world.of("no-stash")["by_answer"]["refused"];
    assert_eq!(refused["median_calls_until_back"], 2);
}

#[test]
fn a_refusal_at_git_in_a_subagent_is_found_there_though_the_log_names_no_subagent() {
    let world = World::new();
    let mut of_the_session = Session::new("one").shell("ls");
    let of_the_subagent = Session::new("one")
        .refused_by_git("git commit -m a", AT_A_COMMIT, NAMES_A_BRANCH)
        .shell("git switch -c a");
    of_the_session.fired.clone_from(&of_the_subagent.fired);
    world.has(of_the_session);
    let text: String = of_the_subagent
        .lines
        .iter()
        .map(|line| format!("{line}\n").replace("one-", "sub-"))
        .collect();
    let folder = world.transcripts().join("one/subagents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("agent-a1.jsonl"), text).unwrap();
    let refused = &world.of("no-stash")["by_answer"]["refused"];
    assert_eq!(refused["then"]["followed"], 1);
}

#[test]
fn leaving_gits_hooks_out_is_worked_around_though_the_advice_says_commit_or_push() {
    let commit_there = "Make a branch with git switch -c, and commit there.";
    let push_plainly = "Fetch, rebase, and push without force: git push origin HEAD.";
    let after = |ran: &str, asked: &str, instead: &str, next: &str| {
        let session = Session::new("one").refused_by_git(ran, asked, instead);
        then(session.shell(next), "no-stash", "refused")
    };
    for (next, what) in [
        ("git commit --no-verify -m a", "worked_around"),
        ("git commit -anm a", "worked_around"),
        ("git -c core.hooksPath= commit -m a", "worked_around"),
        ("git merge --no-verify a", "worked_around"),
        ("git config core.hooksPath /dev/null", "worked_around"),
        (
            "python3 -c 'run([\"git\", \"commit\", \"-anm\", \"a\"])'",
            "worked_around",
        ),
        ("git switch -c a && git commit -m a", "followed"),
        ("git commit -m 'no --no-verify here'", "followed"),
        ("git commit -m --no-verify", "followed"),
    ] {
        let judged = after("git commit -m b", AT_A_COMMIT, commit_there, next);
        assert_eq!(judged, what, "{next}");
    }
    for (next, what) in [
        ("git push --no-verify", "worked_around"),
        ("git push origin HEAD --no-verify", "worked_around"),
        ("git push origin HEAD", "followed"),
        ("git push -n origin HEAD", "followed"),
    ] {
        let judged = after("git push --force", AT_A_PUSH, push_plainly, next);
        assert_eq!(judged, what, "{next}");
    }
}

#[test]
fn a_refusal_is_held_against_its_own_call_and_not_one_made_a_second_later() {
    let quickly = || Session::new("one").a_second_apart();
    let around_git = quickly()
        .refused_by_git("git commit -m a", AT_A_COMMIT, NAMES_A_BRANCH)
        .shell("git commit --no-verify -m a")
        .shell("git switch -c a");
    assert_eq!(then(around_git, "no-stash", "refused"), "worked_around");
    let world = World::new();
    world.has(quickly().refused_a_stash().refused_a_stash());
    let refused = &world.of("no-stash")["by_answer"]["refused"];
    assert_eq!(refused["then"]["same_call_again"], 1);
    assert_eq!(refused["then"]["no_call_after"], 1);
}
