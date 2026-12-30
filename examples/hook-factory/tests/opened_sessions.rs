#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-opened";
const THREAD: &str = "thread-1";
const HANDLERS: &str = "greets,breaks,guards,counts,tells";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    id: i64,
    session: String,
    thread: Option<String>,
    checkout: String,
    state: String,
    reached_by: String,
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(world.checkout())
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        world
    }

    fn checkout(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.checkout().join(".wf")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.checkout())
            .env("WF_STATE_DIR", self.state_dir())
            .env("T3CODE_THREAD_ID", THREAD)
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("CLAUDE_CODE_SESSION_ID", SESSION)
            .env_remove("HOOK_HANDLERS")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("HOOK_LIMIT_MS")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, event: &str, fields: Value) {
        assert_quiet(&heard(
            self.command(&["hook", "claude-code"]),
            session,
            event,
            fields,
        ));
    }

    fn starts(&self, session: &str, source: &str) {
        self.hook(session, "SessionStart", json!({"source": source}));
    }

    fn uses_a_tool(&self, session: &str) {
        self.hook(
            session,
            "PreToolUse",
            json!({"tool_name": "Bash", "tool_input": {"command": "true"}}),
        );
    }

    fn server(&self) -> Server {
        let mut command = self.command(&["mcp"]);
        command.env_remove("CLAUDE_PID").stderr(Stdio::null());
        Server::of(command)
    }

    fn records(&self) -> Vec<Record> {
        let sql = rusqlite::Connection::open(self.state_dir().join("state.db")).unwrap();
        sql.prepare(
            "SELECT id, session, thread, checkout, state, reached_by FROM opened_session ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok(Record {
                id: row.get(0)?,
                session: row.get(1)?,
                thread: row.get(2)?,
                checkout: row.get(3)?,
                state: row.get(4)?,
                reached_by: row.get(5)?,
            })
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    fn only_record(&self) -> Record {
        let mut records = self.records();
        assert_eq!(records.len(), 1, "{records:#?}");
        records.remove(0)
    }

    fn a_minute_passes(&self) {
        for mark in std::fs::read_dir(self.state_dir().join("opened-sessions")).unwrap() {
            let path = mark.unwrap().path();
            let mut mark: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            mark["written_at"] = json!("2026-01-01T00:00:00Z");
            std::fs::write(&path, mark.to_string()).unwrap();
        }
    }
}

fn heard(mut command: Command, session: &str, event: &str, fields: Value) -> Output {
    let mut input = json!({"session_id": session, "cwd": "/elsewhere", "hook_event_name": event});
    input
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let mut child = command.spawn().unwrap();
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes());
    child.wait_with_output().unwrap()
}

fn assert_quiet(output: &Output) {
    assert!(
        output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
}

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn of(mut command: Command) -> Server {
        let mut child = command.spawn().unwrap();
        let mut server = Server {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        server.asks("ping", &json!({}));
        server
    }

    fn asks(&mut self, method: &str, params: &Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn calls_a_tool(&mut self) {
        let call = json!({"name": "past_answers", "arguments": {"words": "anything"}});
        let answer = self.asks("tools/call", &call);
        assert_eq!(answer["result"]["isError"], false, "{answer}");
    }

    fn ends(mut self) {
        drop(self.stdin.take());
        self.child.wait().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_hook_and_a_server_leave_one_record_in_either_order() {
    let hook_first = World::new();
    hook_first.starts(SESSION, "startup");
    let before = hook_first.only_record();
    assert_eq!(before.reached_by, "hooks");
    let _server = hook_first.server();
    let server_first = World::new();
    let _other = server_first.server();
    assert_eq!(server_first.only_record().reached_by, "tools");
    server_first.starts(SESSION, "startup");
    for world in [&hook_first, &server_first] {
        assert_eq!(
            world.only_record(),
            Record {
                id: before.id,
                session: SESSION.into(),
                thread: Some(THREAD.into()),
                checkout: world.checkout().display().to_string(),
                state: "open".into(),
                reached_by: "both".into(),
            }
        );
    }
}

#[test]
fn a_hook_and_a_server_that_start_at_once_leave_one_record_also_in_a_new_state_directory() {
    for _ in 0..5 {
        let world = World::new();
        std::thread::scope(|scope| {
            scope.spawn(|| world.starts(SESSION, "startup"));
            scope.spawn(|| world.server().calls_a_tool());
            scope.spawn(|| world.uses_a_tool(SESSION));
        });
        assert_eq!(world.only_record().session, SESSION);
    }
}

#[test]
fn a_server_that_replaces_another_keeps_the_record_also_when_the_first_ended_cleanly() {
    let world = World::new();
    drop(world.server());
    let first = world.only_record();
    world.server().ends();
    assert_eq!(world.only_record().state, "ended");
    let _third = world.server();
    assert_eq!(world.only_record(), first);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_compacted_or_resumed_conversation_is_the_same_session_and_a_cleared_one_another_in_its_thread()
{
    let world = World::new();
    let mut server = world.server();
    world.starts(SESSION, "startup");
    let first = world.only_record();
    world.starts(SESSION, "compact");
    assert_eq!(world.only_record(), first);
    world.hook(SESSION, "SessionEnd", json!({"reason": "clear"}));
    world.starts("after-the-clear", "clear");
    server.calls_a_tool();
    let records = world.records();
    let shown: Vec<(&str, &str, &str)> = records
        .iter()
        .map(|record| {
            assert_eq!(record.thread.as_deref(), Some(THREAD));
            (
                record.session.as_str(),
                record.state.as_str(),
                record.reached_by.as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (SESSION, "ended", "both"),
            ("after-the-clear", "open", "both")
        ],
        "the server outlives the cleared session, so its calls are the next one's"
    );
    world.starts(SESSION, "resume");
    let records = world.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0], first);
}

#[test]
fn with_the_database_locked_the_hook_gives_up_within_a_second_and_the_next_event_makes_the_record()
{
    let world = World::new();
    world.starts("earlier", "startup");
    let mut locked = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    let writer = locked
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let mut quickest = Duration::MAX;
    for _ in 0..5 {
        #[expect(
            clippy::disallowed_methods,
            reason = "the test measures how long the hook holds up its session"
        )]
        let began = Instant::now();
        world.starts(SESSION, "startup");
        quickest = quickest.min(began.elapsed());
    }
    assert!(quickest < Duration::from_secs(1), "{quickest:?} at best");
    drop(writer);
    assert_eq!(world.only_record().session, "earlier");
    world.uses_a_tool(SESSION);
    assert_eq!(world.records()[1].session, SESSION);
}

#[test]
fn a_handler_whose_database_stays_locked_fails_within_the_hooks_limit_and_the_log_says_why() {
    let world = World::new();
    world.starts("earlier", "startup");
    let mut locked = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    let _writer = locked
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let limit = Duration::from_secs(10);
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("HOOK_HANDLERS", HANDLERS)
        .env("HOOK_LIMIT_MS", limit.as_millis().to_string());
    let forbidden = json!({"tool_name": "Bash", "tool_input": {"command": "forbidden"}});
    #[expect(
        clippy::disallowed_methods,
        reason = "the test measures how long the hook holds up its session"
    )]
    let began = Instant::now();
    let output = heard(hook, SESSION, "PreToolUse", forbidden);
    let took = began.elapsed();
    let told: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        told["hookSpecificOutput"],
        json!({
            "hookEventName": "PreToolUse",
            "additionalContext": format!("greets {SESSION} of unit None"),
            "permissionDecision": "deny",
            "permissionDecisionReason": "Bash may not run that",
        }),
        "the handlers that need no store are heard, and the one that does says nothing"
    );
    assert!(took < limit, "{took:?}");
    let log = rusqlite::Connection::open(world.state_dir().join("log.db")).unwrap();
    let told_locked: i64 = log
        .query_row(
            "SELECT count(*) FROM event WHERE name = 'hook.failed'
             AND json_extract(fields, '$.handler') = 'counts'
             AND json_extract(fields, '$.error') LIKE '%database is locked%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(told_locked > 0, "the log names no handler the lock stopped");
}

#[test]
fn a_locked_database_and_a_start_line_that_never_answers_hold_a_start_for_less_than_a_second_together()
 {
    let world = World::new();
    world.starts("earlier", "startup");
    let mut locked = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    let _writer = locked
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let mut quickest = Duration::MAX;
    for _ in 0..5 {
        let mut hook = world.command(&["hook", "claude-code"]);
        hook.env("HOOK_START_LINES", "1");
        #[expect(
            clippy::disallowed_methods,
            reason = "the test measures how long the hook holds up its session"
        )]
        let began = Instant::now();
        let output = heard(hook, SESSION, "SessionStart", json!({"source": "startup"}));
        quickest = quickest.min(began.elapsed());
        let told: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            told["hookSpecificOutput"]["additionalContext"],
            "Ready.\nLeft out: stuck (slow)."
        );
    }
    assert!(quickest < Duration::from_secs(1), "{quickest:?} at best");
    assert_eq!(world.only_record().session, "earlier");
}

#[test]
fn a_first_event_whose_handler_hangs_still_leaves_a_record_that_its_log_lines_name() {
    let world = World::new();
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("HOOK_HANDLERS", "sleeps,greets")
        .env("HOOK_LIMIT_MS", "3000");
    let call = json!({"tool_name": "Bash", "tool_input": {"command": "true"}});
    let output = heard(hook, SESSION, "PreToolUse", call);
    let told: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        told["hookSpecificOutput"]["additionalContext"],
        format!("greets {SESSION} of unit None")
    );
    let id = world.only_record().id;
    let log = rusqlite::Connection::open(world.state_dir().join("log.db")).unwrap();
    for name in ["hook.over_time", "hook.answered"] {
        let logged: Option<i64> = log
            .query_row(
                "SELECT json_extract(span.fields, '$.opened_session')
                 FROM event JOIN span ON span.id = event.span WHERE event.name = ?1",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(logged, Some(id), "{name}");
    }
}

#[test]
fn a_session_a_lane_started_gets_no_record() {
    let world = World::new();
    world.starts("a person's", "startup");
    for handlers in [false, true] {
        let mut hook = world.command(&["hook", "claude-code"]);
        hook.env("WF_UNIT", "7")
            .env("WF_ATTEMPT", "1")
            .env("WF_EFFECT", "9");
        if handlers {
            hook.env("HOOK_HANDLERS", HANDLERS);
        }
        let output = heard(hook, SESSION, "SessionStart", json!({"source": "startup"}));
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(world.only_record().session, "a person's");
}

#[test]
fn an_event_within_a_minute_of_the_last_write_opens_no_store() {
    let world = World::new();
    world.starts(SESSION, "startup");
    let database = world.state_dir().join("state.db");
    std::fs::rename(&database, world.dir.path().join("aside.db")).unwrap();
    world.uses_a_tool(SESSION);
    world.hook(SESSION, "Stop", json!({"stop_hook_active": false}));
    assert!(!database.exists(), "the hook opened the store to look");
    world.a_minute_passes();
    world.uses_a_tool(SESSION);
    assert!(database.exists(), "a minute later it is written again");
}

#[test]
fn a_guard_refuses_in_a_recorded_session_and_a_call_it_lets_through_opens_no_store() {
    let world = World::new();
    let runs = |command: &str| {
        let mut hook = world.command(&["hook", "claude-code"]);
        hook.env("HOOK_GUARDS", "1").env("HOOK_LIMIT_MS", "60000");
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        heard(hook, SESSION, "PreToolUse", call)
    };
    let assert_refused = |output: &Output| {
        let told: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(told["hookSpecificOutput"]["permissionDecision"], "deny");
    };
    assert_refused(&runs("shred --all"));
    let id = world.only_record().id;
    let database = world.state_dir().join("state.db");
    std::fs::rename(&database, world.dir.path().join("aside.db")).unwrap();
    assert_quiet(&runs("shred draft"));
    assert!(!database.exists(), "the hook opened the store to look");
    assert_refused(&runs("shred --all"));
    let log = rusqlite::Connection::open(world.state_dir().join("log.db")).unwrap();
    let logged: Vec<Option<i64>> = log
        .prepare(
            "SELECT json_extract(span.fields, '$.opened_session')
             FROM event JOIN span ON span.id = event.span WHERE event.name = 'guard.fired'",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(logged, [Some(id), Some(id)]);
}

#[test]
fn neither_a_prompt_nor_what_a_tool_was_given_is_kept() {
    let world = World::new();
    let hook = |event, fields| {
        let mut command = world.command(&["hook", "claude-code"]);
        command.env("HOOK_LIMIT_MS", "60000");
        assert_quiet(&heard(command, SESSION, event, fields));
    };
    hook("UserPromptSubmit", json!({"prompt": "marzipan"}));
    world.a_minute_passes();
    let call = json!({"tool_name": "Bash", "tool_input": {"command": "marzipan"}});
    hook("PreToolUse", call);
    let mut unread = vec![world.state_dir()];
    while let Some(dir) = unread.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                unread.push(path);
            } else {
                let kept = std::fs::read(&path).unwrap();
                assert!(
                    !kept.windows(8).any(|window| window == b"marzipan"),
                    "{} holds it",
                    path.display()
                );
            }
        }
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_session_started_from_anothers_shell_is_recorded_as_its_child_by_the_hooks_alone() {
    let world = World::new();
    world.starts("the-parent", "startup");
    let mut child_app = Command::new("sleep").arg("60").spawn().unwrap();
    let mut hook = world.command(&["hook", "claude-code"]);
    hook.env("CLAUDE_PID", child_app.id().to_string());
    let output = heard(
        hook,
        "the-child",
        "SessionStart",
        json!({"source": "startup"}),
    );
    child_app.kill().unwrap();
    child_app.wait().unwrap();
    assert_quiet(&output);
    let parents: Vec<Option<String>> =
        rusqlite::Connection::open(world.state_dir().join("state.db"))
            .unwrap()
            .prepare("SELECT parent FROM opened_session ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(parents, [None, Some(String::from("the-parent"))]);
}

#[test]
fn a_reviewer_a_session_asked_for_is_no_session_a_person_opened_and_is_held_by_the_guards() {
    let world = World::new();
    world.starts("opened", "startup");
    let hears = |event: &str, fields: Value| {
        let mut reviewer = world.command(&["hook", "claude-code"]);
        reviewer
            .env("WF_REVIEW", "1")
            .env("HOOK_GUARDS", "1")
            .env("HOOK_HANDLERS", "greets")
            .env("HOOK_START_LINES", "1");
        heard(reviewer, "reviewer", event, fields)
    };
    let runs = |command: &str| {
        let call = json!({"command": command});
        json!({"tool_name": "Bash", "tool_input": call, "permission_mode": "dontAsk"})
    };
    assert_quiet(&hears("SessionStart", json!({"source": "startup"})));
    assert_quiet(&hears("PreToolUse", runs("burn-in draft")));
    assert_quiet(&hears("Stop", json!({"stop_hook_active": false})));

    let refused = hears("PreToolUse", runs("burn draft"));
    let said = String::from_utf8(refused.stdout).unwrap();
    assert!(said.contains(r#""permissionDecision":"deny""#), "{said}");
    assert!(said.contains("Burnt paper cannot be put back."), "{said}");
    assert_eq!(world.only_record().session, "opened");
}
