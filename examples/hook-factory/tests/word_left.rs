#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::{Value, json};
use test_services::command_in_world;

const TEXT: &str = "the zinnia parser is yours";
const TELLS_TWO: &str = "hook-factory sessions tell two 'some text'";
const FOLDS: &str = "fold the crane";
const STAPLES: &str = "staple the paper";
const A_WEEK_IN_MICROSECONDS: i64 = 7 * 24 * 3600 * 1_000_000;
const ONCE_ITS_PARENT_IS_GONE: &str = concat!(
    test_services::wait_in_sh!(
        until r#"read -r _ _ _ parent _ < /proc/$$/stat && read -r name < "/proc/$parent/comm" && [ "$name" != setsid ]"#,
        "setsid to leave the command to itself"
    ),
    "\nexec \"$0\" \"$@\""
);

struct World {
    dir: tempfile::TempDir,
    another_app: Child,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.another_app.kill();
        let _ = self.another_app.wait();
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            another_app: Command::new("sleep").arg("300").spawn().unwrap(),
        };
        for folder in ["repo", "config/projects/a-project"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        let git = command_in_world("git", &world.at("repo"))
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.at("repo"))
            .status()
            .unwrap();
        assert!(git.success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn set_up(&self, mut command: Command) -> Command {
        command
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("CODEX_HOME", self.at("codex"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in ["HOOK_HANDLERS", "CLAUDE_PID", "WF_ATTEMPT", "WF_EFFECT"]
            .iter()
            .chain(wf::SET_BY_AN_AGENT_APP)
            .chain(&lane::VARS_THAT_NAME_A_CONVERSATION)
        {
            command.env_remove(unset);
        }
        command
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command.args(args);
        self.set_up(command)
    }

    fn typed_in_a_terminal(&self, set: &[(&str, &str)], args: &[&str]) -> Output {
        let terminal = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&terminal).unwrap();
        unlockpt(&terminal).unwrap();
        let name = ptsname(&terminal, Vec::new()).unwrap();
        let typed_in = std::fs::File::options()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap();
        self.below_nobody((&["-c"], set), typed_in.into(), args)
    }

    fn below_nobody(
        &self,
        (setsid, set): (&[&str], &[(&str, &str)]),
        stdin: Stdio,
        args: &[&str],
    ) -> Output {
        let mut command = command_in_world("setsid", self.dir.path());
        command
            .args(setsid)
            .args(["-f", "sh", "-c", ONCE_ITS_PARENT_IS_GONE])
            .arg(env!("CARGO_BIN_EXE_hook-factory"))
            .args(args);
        let mut command = self.set_up(command);
        command.envs(set.iter().copied());
        command.stdin(stdin).output().unwrap()
    }

    fn hook(&self, of: (&str, u32), session: &str, fields: &Value) -> Child {
        self.hook_with(&[], of, session, fields)
    }

    fn drawn(&self, set: &[(&str, &str)], event: &str, command: &str) -> String {
        let input = json!({
            "hook_event_name": event, "conversation_id": "drawn", "cursor_version": "2",
            "prompt": "go on", "tool_name": "Shell", "tool_use_id": "t",
            "tool_input": {"command": command},
        });
        said(self.hook_with(set, ("cursor", 1), "drawn", &input))
    }

    fn hook_with(
        &self,
        set: &[(&str, &str)],
        (app, process): (&str, u32),
        session: &str,
        fields: &Value,
    ) -> Child {
        let mut input = json!({"session_id": session, "cwd": self.at("repo")});
        let fields = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(fields);
        let mut child = self
            .command(&["hook", app])
            .env("CLAUDE_PID", process.to_string())
            .envs(set.iter().copied())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }

    fn hears(&self, session: &str, fields: &Value) -> String {
        let of = ("claude-code", self.another_app.id());
        said(self.hook(of, session, fields))
    }

    fn starts_in(&self, process: u32, session: &str) {
        let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
        said(self.hook(("claude-code", process), session, &start));
    }

    fn starts(&self, session: &str) {
        self.starts_in(self.another_app.id(), session);
    }

    fn was_asked(&self, session: &str, text: &str) {
        let line = json!({
            "type": "user", "uuid": text, "sessionId": session, "entrypoint": "cli",
            "timestamp": "2026-01-01T00:00:00Z", "message": {"content": text},
        });
        let transcript = format!("config/projects/a-project/{session}.jsonl");
        std::fs::write(self.at(&transcript), format!("{line}\n")).unwrap();
    }

    fn tells(&self, session: &str, text: &str) -> String {
        let output = self.command(&["sessions", "tell", session, text]).output();
        succeeded(output.unwrap())
    }

    fn is_refused(&self, session: &str) -> String {
        let output = self.command(&["sessions", "tell", session, TEXT]).output();
        let output = output.unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(self.waiting(), 0);
        String::from_utf8(output.stderr).unwrap()
    }

    fn waiting(&self) -> usize {
        let files = std::fs::read_dir(self.at("state/words"));
        files.map_or(0, |files| {
            files
                .filter(|file| {
                    let name = file.as_ref().unwrap().file_name();
                    name.to_str().unwrap().ends_with(".word")
                })
                .count()
        })
    }

    fn gets_older(&self, by: i64) {
        for file in std::fs::read_dir(self.at("state/words")).unwrap() {
            let path = file.unwrap().path();
            let mut word: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let at: jiff::Timestamp = word["at"].as_str().unwrap().parse().unwrap();
            let earlier = jiff::Timestamp::from_microsecond(at.as_microsecond() - by).unwrap();
            word["at"] = json!(earlier);
            std::fs::write(&path, word.to_string()).unwrap();
        }
    }

    fn state(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.at("state/state.db")).unwrap()
    }

    fn moves(&self) -> Vec<Value> {
        rusqlite::Connection::open(self.at("state/log.db"))
            .unwrap()
            .prepare("SELECT fields FROM event WHERE name = 'session_word.moved' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|fields| serde_json::from_str(&fields.unwrap()).unwrap())
            .collect()
    }

    fn assert_the_log_never_holds(&self, text: &str) {
        for log in ["log.db", "log.db-wal"] {
            let log = std::fs::read(self.at("state").join(log)).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&log).contains(text));
        }
    }
}

fn succeeded(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn said(child: Child) -> String {
    succeeded(child.wait_with_output().unwrap())
}

fn call(event: &str, command: &str) -> Value {
    json!({"hook_event_name": event, "tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}, "tool_response": {}})
}

fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no {part:?} in {text:?}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn word_is_brought_once_at_the_next_call_also_when_many_run_at_once() {
    let world = World::new();
    world.starts("two");
    let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
    said(world.hook(("codex", 1), "other", &start));
    world.starts_in(std::process::id(), "one");
    world.was_asked("one", FOLDS);
    world.was_asked("two", STAPLES);
    let told = world.tells("two", TEXT);
    has(&told, &[STAPLES, "waits until", "quiet since", "just now"]);

    let calls: Vec<Child> = (0..6)
        .map(|nth| {
            let of = ("claude-code", world.another_app.id());
            world.hook(of, "two", &call("PreToolUse", &format!("echo {nth}")))
        })
        .collect();
    let brought: Vec<String> = calls
        .into_iter()
        .map(said)
        .filter(|answer| answer.contains(TEXT))
        .collect();
    assert_eq!(brought.len(), 1, "{brought:?}");
    has(
        &brought[0],
        &[
            "from another session, not from the person",
            "claude-code session one",
            FOLDS,
        ],
    );
    assert_eq!(world.waiting(), 0);
    assert!(
        !world
            .hears("two", &call("PostToolUse", "ls"))
            .contains(TEXT)
    );

    let moves = world.moves();
    let length = TEXT.len();
    let steps: Vec<Value> = moves
        .iter()
        .map(|it| json!([it["sender"], it["receiver"], it["length"], it["to"]]))
        .collect();
    assert_eq!(
        steps,
        [
            json!(["one", "two", length, "waiting"]),
            json!(["one", "two", length, "read"])
        ]
    );

    world.tells("other", TEXT);
    let answer = said(world.hook(("codex", 1), "other", &call("PreToolUse", "ls")));
    has(&answer, &[TEXT, "session one"]);
    world.assert_the_log_never_holds("zinnia");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_command_run_inside_a_session_is_signed_with_it_and_never_as_a_person() {
    let world = World::new();
    world.starts("two");
    let arguments = ["sessions", "tell", "two", TEXT];
    let reads = || world.hears("two", &call("PreToolUse", "ls"));

    let mut named_by_its_shell = world.command(&arguments);
    named_by_its_shell.env(lane::CODEX_THREAD_VAR, "a-codex-thread");
    succeeded(named_by_its_shell.output().unwrap());
    has(&reads(), &["codex session a-codex-thread"]);

    let mut of_a_lane = world.command(&arguments);
    of_a_lane.env("WF_UNIT", "7");
    succeeded(of_a_lane.output().unwrap());
    has(&reads(), &["a lane's session on unit 7"]);

    let drawn = |event: &str| world.drawn(&[], event, TELLS_TWO);
    drawn("preToolUse");
    succeeded(world.below_nobody((&[], &[]), Stdio::null(), &arguments));
    has(&reads(), &["cursor session drawn"]);
    drawn("postToolUse");

    succeeded(world.below_nobody((&[], &[]), Stdio::null(), &arguments));
    has(&reads(), &["wf cannot tell which one left it"]);

    world.starts_in(std::process::id(), "one");
    let mut claims_another = world.command(&arguments);
    claims_another.env(lane::CLAUDE_SESSION_VAR, "somebody-else");
    succeeded(claims_another.output().unwrap());
    has(&reads(), &["claude-code session one"]);
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_command_typed_in_a_terminal_is_said_to_come_from_one() {
    let world = World::new();
    world.starts("two");
    let arguments = ["sessions", "tell", "two", TEXT];
    succeeded(world.typed_in_a_terminal(&[], &arguments));
    let read = world.hears("two", &call("PreToolUse", "ls"));
    has(&read, &["Word from a terminal", TEXT]);
    assert!(!read.contains("another session"), "{read}");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_command_with_any_sign_of_an_agent_app_is_not_said_to_come_from_a_terminal() {
    let world = World::new();
    world.starts("two");
    for name in wf::SET_BY_AN_AGENT_APP {
        let arguments = ["sessions", "tell", "two", TEXT];
        succeeded(world.typed_in_a_terminal(&[(name, "1")], &arguments));
        let read = world.hears("two", &call("PreToolUse", "ls"));
        has(&read, &["not from the person", TEXT]);
        assert!(!read.contains("Word from a terminal"), "{name}: {read}");
    }
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_call_that_never_ran_signs_nothing_a_person_or_another_agent_leaves() {
    let world = World::new();
    world.starts("two");
    let arguments = ["sessions", "tell", "two", TEXT];
    let reads = || world.hears("two", &call("PreToolUse", "ls"));
    let by_an_unnamed_agent = || {
        succeeded(world.typed_in_a_terminal(&[("COPILOT_CLI", "1")], &arguments));
        reads()
    };

    world.drawn(&[], "preToolUse", TELLS_TWO);
    succeeded(world.typed_in_a_terminal(&[], &arguments));
    has(&reads(), &["Word from a terminal", TEXT]);
    has(&by_an_unnamed_agent(), &["cursor session drawn"]);
    world.drawn(&[], "beforeSubmitPrompt", "");
    has(
        &by_an_unnamed_agent(),
        &["wf cannot tell which one left it"],
    );

    let guarded = [("HOOK_GUARDS", "1")];
    let refused = world.drawn(&guarded, "preToolUse", &format!("burn draft; {TELLS_TWO}"));
    has(&refused, &["Burnt paper"]);
    has(
        &by_an_unnamed_agent(),
        &["wf cannot tell which one left it"],
    );

    world.drawn(&[], "preToolUse", "rg 'foo sessions tell bar'");
    has(
        &by_an_unnamed_agent(),
        &["wf cannot tell which one left it"],
    );
}

#[test]
fn word_waits_for_a_step_that_can_carry_it_and_a_subagent_does_not_take_it() {
    let world = World::new();
    said(world.hook(("cursor", 1), "drawn", &json!({"hook_event_name": "sessionStart", "conversation_id": "drawn", "cursor_version": "2"})));
    world.starts("two");
    world
        .state()
        .execute("UPDATE opened_session SET seen_at = seen_at - 7200000", [])
        .unwrap();
    let told = world.tells("two", TEXT);
    has(&told, &["waits until", "(2h 0m ago)"]);
    let mut by_a_subagent = call("PreToolUse", "ls");
    by_a_subagent["agent_id"] = json!("helper");
    assert!(!world.hears("two", &by_a_subagent).contains(TEXT));
    let stop = json!({"hook_event_name": "Stop", "stop_hook_active": true});
    assert!(!world.hears("two", &stop).contains(TEXT));
    assert_eq!(world.waiting(), 1);
    let prompt = json!({"hook_event_name": "UserPromptSubmit", "prompt": "go on"});
    has(&world.hears("two", &prompt), &[TEXT]);

    world.tells("drawn", TEXT);
    let cursors = |event: &str| {
        let input = json!({
            "hook_event_name": event, "conversation_id": "drawn", "cursor_version": "2",
            "tool_name": "Shell", "tool_use_id": "t", "tool_input": {"command": "ls"},
        });
        said(world.hook(("cursor", 1), "drawn", &input))
    };
    assert!(!cursors("preToolUse").contains(TEXT));
    has(&cursors("postToolUse"), &[TEXT]);

    world.tells("two", TEXT);
    let first_stop = json!({"hook_event_name": "Stop", "stop_hook_active": false});
    has(&world.hears("two", &first_stop), &[TEXT, "block"]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn an_ended_session_is_refused_with_its_end_and_an_unknown_one_with_where_to_look() {
    let world = World::new();
    world.starts("two");
    let end = json!({"hook_event_name": "SessionEnd", "reason": "exit"});
    world.hears("two", &end);
    has(
        &world.is_refused("two"),
        &["session two ended at", "just now"],
    );

    let mut process = Command::new("sleep").arg("300").spawn().unwrap();
    world.starts_in(process.id(), "gone");
    process.kill().unwrap();
    process.wait().unwrap();
    has(&world.is_refused("gone"), &["is gone", "last active at"]);
    has(
        &world.is_refused("nobody"),
        &["no session nobody", "sessions"],
    );
}

#[test]
fn word_nobody_read_within_a_week_is_dropped_and_the_log_says_so() {
    let world = World::new();
    world.starts("two");
    world.tells("two", TEXT);
    world.gets_older(A_WEEK_IN_MICROSECONDS - 60_000_000);
    world.starts("another");
    assert_eq!(world.waiting(), 1);
    world.gets_older(60_000_000);
    world.starts("a-third");
    assert_eq!(world.waiting(), 0);
    world.tells("two", TEXT);
    world.gets_older(A_WEEK_IN_MICROSECONDS);
    assert!(!world.hears("two", &call("PreToolUse", "ls")).contains(TEXT));
    let moves = world.moves();
    let ends: Vec<&Value> = moves.iter().map(|moved| &moved["to"]).collect();
    assert_eq!(ends, ["waiting", "dropped", "waiting", "dropped"]);
}

#[test]
fn a_session_that_holds_a_unit_reads_it_and_a_lanes_is_refused_with_what_reaches_it() {
    let world = World::new();
    world.starts("two");
    world
        .state()
        .execute("INSERT INTO unit (id, title, state, attempt, created_at, holder, lease_until) VALUES (4, 'Fold', 'claimed', 1, 0, 'claude-session-two', 99999999999999)", [])
        .unwrap();
    world.tells("two", TEXT);
    has(&world.hears("two", &call("PreToolUse", "ls")), &[TEXT]);

    rusqlite::Connection::open(world.at("state/log.db"))
        .unwrap()
        .execute(
            "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (1, 'INFO', 'lane', 'worker.selected', 'i', ?1)",
            [json!({"unit": 5, "attempt": 1, "job": 1, "session": "of-a-lane"}).to_string()],
        )
        .unwrap();
    let refused = world.is_refused("of-a-lane");
    has(&refused, &["a lane's, on unit 5", "tracker tell 5 TEXT"]);
}

#[test]
fn a_lanes_session_is_known_by_the_id_its_app_gave_it_while_it_runs_and_once_it_ended() {
    let world = World::new();
    world.starts("two");
    rusqlite::Connection::open(world.at("state/log.db"))
        .unwrap()
        .execute(
            "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (1, 'INFO', 'lane', 'worker.selected', 'i', ?1)",
            [json!({"unit": 5, "attempt": 1, "job": 1, "session": "made-up-by-wf"}).to_string()],
        )
        .unwrap();
    let in_its_lane = [
        ("WF_UNIT", "5"),
        ("WF_ATTEMPT", "1"),
        ("WF_EFFECT", "1"),
        ("HOOK_HANDLERS", "greets"),
    ];
    let of = ("codex", 1);
    let ls = call("PreToolUse", "ls");
    said(world.hook_with(&in_its_lane, of, "codexs-own-id", &ls));
    let refused = world.is_refused("codexs-own-id");
    has(&refused, &["a lane's, on unit 5", "tracker tell 5 TEXT"]);

    world
        .state()
        .execute_batch(
            r#"INSERT INTO unit (id, title, state, attempt, created_at) VALUES (6, 'Fold', 'done', 1, 0);
            INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (6, 1, 1, 'session', '{}', 0);
            UPDATE effect SET ended_at = 1, result = '{"said":"silent","session":"also-made-up","owner":{"native":"codexs-id-with-no-hook"}}' WHERE unit = 6;"#,
        )
        .unwrap();
    let refused = world.is_refused("codexs-id-with-no-hook");
    has(&refused, &["a lane's, on unit 6", "tracker tell 6 TEXT"]);
}
