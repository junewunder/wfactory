#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use support::{logged, told};
use wf::{Value, json};

const TYPED: &str = "cargo test -p lane --test pull_request_lands";
const STEP: [&str; 3] = ["1", "2", "7"];
const NAMES_THE_SESSION_AROUND: [&str; 3] =
    ["T3CODE_THREAD_ID", "CLAUDE_CODE_SESSION_ID", "CLAUDE_PID"];
const BUILD: &str = "cargo build --workspace --all-targets";
const CLIPPY: &str = "cargo clippy --workspace --all-targets -- -D warnings";
const SKIPS_THE_HOOKS: &str = "cd a && git commit --no-verify -m a";

fn job(name: &str, command: &str) -> Value {
    let command: Vec<&str> = command.split(' ').collect();
    json!({"name": name, "command": command, "time_limit": "PT30M", "memory_max": null})
}

fn state_with_a_session_offered(jobs: &[Value]) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "Fix the login", "", "issue").unwrap();
    let ask = json!({
        "prompt": "Fix it.",
        "time_limit": "PT1H",
        "memory_max": null,
        "may_run": [],
        "may_start": jobs,
    });
    support::session_began(state.path(), 7, 1, &ask);
    state
}

fn checkout() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn in_the_shell_of(state: &Path, step: Option<[&str; 3]>, command: &str) -> Command {
    let mut shell = support::in_the_shell_of(&checkout(), state, step, command);
    for name in NAMES_THE_SESSION_AROUND {
        shell.env_remove(name);
    }
    shell
}

fn typed(command: &str) -> Value {
    json!({
        "session_id": "s1",
        "cwd": checkout(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command, "description": "Run the tests"},
    })
}

fn hooks_before_a_shell_call() -> Vec<String> {
    let settings = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/settings.json");
    let settings: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    settings["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .inspect(|group| assert!(group["matcher"].is_null(), "{group}"))
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .map(|hook| hook["command"].as_str().unwrap().to_owned())
        .collect()
}

fn answers(state: &Path, step: Option<[&str; 3]>, input: &Value) -> Vec<Value> {
    hooks_before_a_shell_call()
        .iter()
        .map(|hook| told(in_the_shell_of(state, step, hook), input))
        .inspect(|output| {
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert!(output.stderr.is_empty(), "{output:?}");
        })
        .filter(|output| !output.stdout.is_empty())
        .map(|output| serde_json::from_slice(&output.stdout).unwrap())
        .collect()
}

fn refused(state: &Path, step: [&str; 3], command: &str) -> String {
    refused_in(state, Some(step), command)
}

fn refused_in(state: &Path, step: Option<[&str; 3]>, command: &str) -> String {
    let answers = answers(state, step, &typed(command));
    let [answer] = answers.as_slice() else {
        let broke = logged(state, "guard.broke");
        panic!("not one answer to {command:?}: {answers:#?}, and these guards broke: {broke:#?}");
    };
    let answer = &answer["hookSpecificOutput"];
    assert_eq!(answer["permissionDecision"], "deny", "{answer}");
    answer["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn passes(state: &Path, step: Option<[&str; 3]>, input: &Value) {
    assert_eq!(answers(state, step, input), [Value::Null; 0], "{input}");
}

fn fired(state: &Path) -> Vec<Value> {
    logged(state, "guard.fired")
}

#[test]
fn a_command_an_offered_job_runs_is_refused_once_naming_the_job_and_logged_once() {
    for (offered, name) in [
        (job("pull_request", TYPED), "pull_request"),
        (job("test", "cargo test"), "test"),
    ] {
        let state = state_with_a_session_offered(&[offered]);
        let spelled = [TYPED, " cargo  test -p lane   --test pull_request_lands "];
        for command in spelled {
            let said = refused(state.path(), STEP, command);
            assert!(
                said.contains("start_job")
                    && said.contains(&format!("name {name}"))
                    && said.contains("pull_request"),
                "{said}"
            );
            assert_eq!(said.lines().count(), 1, "{said}");
        }
        passes(
            state.path(),
            Some(STEP),
            &typed(&format!("{TYPED} one_test")),
        );
        let logged = fired(state.path());
        assert_eq!(logged.len(), spelled.len(), "{logged:?}");
        for (logged, command) in logged.iter().zip(spelled) {
            let instead = logged["instead"].as_str().unwrap();
            assert!(
                instead.contains("start_job") && instead.contains(&format!("name {name}")),
                "{instead}"
            );
            let mut logged = logged.clone();
            logged.as_object_mut().unwrap().remove("instead");
            assert_eq!(
                logged,
                json!({
                    "guard": "offered",
                    "answer": "refuse",
                    "session": "s1",
                    "unit": 1,
                    "attempt": 2,
                    "effect": 7,
                    "call": command,
                })
            );
        }
    }
}

#[test]
fn a_cargo_that_is_slow_to_list_the_test_targets_still_leaves_the_command_refused() {
    let state = state_with_a_session_offered(&[job("test", "cargo test")]);
    let bin = state.path().join("bin");
    let path = std::env::var("PATH").unwrap();
    let listed = state.path().join("listed");
    os::write_program(
        bin.join("cargo"),
        format!(
            "#!/bin/sh\nsleep 1\n: > '{}'\nPATH='{path}' exec cargo \"$@\"\n",
            listed.display()
        ),
    )
    .unwrap();
    let hooks = hooks_before_a_shell_call();
    let [hook] = hooks.as_slice() else {
        panic!("not one hook before a shell call: {hooks:#?}");
    };
    let mut shell = in_the_shell_of(state.path(), Some(STEP), hook);
    shell.env("PATH", format!("{}:{path}", bin.display()));
    let output = told(shell, &typed(TYPED));
    let failed = || logged(state.path(), "guard.broke");
    assert!(!output.stdout.is_empty(), "{:?}", failed());
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        answer["hookSpecificOutput"]["permissionDecision"], "deny",
        "{answer}"
    );
    assert!(listed.exists(), "the slow cargo was never asked");
}

#[test]
fn what_the_session_was_not_offered_passes() {
    let state = state_with_a_session_offered(&[job("build", "cargo build")]);
    passes(state.path(), Some(STEP), &typed(TYPED));
    assert!(!wf::log_path(state.path()).exists());
}

#[test]
fn unreadable_input_and_an_unknown_session_pass() {
    let state = state_with_a_session_offered(&[job("pull_request", TYPED)]);
    for input in [json!("cargo test"), json!({"tool_input": {}})] {
        passes(state.path(), Some(STEP), &input);
    }
    for step in [["1", "2", "8"], ["1", "2", "seven"]] {
        passes(state.path(), Some(step), &typed(TYPED));
    }
}

#[test]
fn a_call_no_guard_matches_leaves_no_state_directory_in_a_lanes_session_and_no_log_line_in_another()
{
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    for step in [Some(STEP), None] {
        for command in ["cargo fmt --all", "cargo test -p lane one_test", "ls"] {
            passes(&state, step, &typed(command));
        }
        assert_eq!(state.exists(), step.is_none());
    }
    assert_eq!(fired(&state), [Value::Null; 0]);
    assert_eq!(logged(&state, "guard.broke"), [Value::Null; 0]);
}

#[test]
fn skipping_the_git_hooks_is_warned_about_in_a_lanes_session_and_in_one_someone_opened() {
    let state = state_with_a_session_offered(&[]);
    let opened = {
        let mut command = support::wfactory(state.path());
        command
            .args(["hook", "claude-code"])
            .env("WF_STATE_DIR", state.path());
        told(command, &typed(SKIPS_THE_HOOKS))
    };
    let opened: Value = serde_json::from_slice(&opened.stdout).unwrap();
    let in_a_lane = answers(state.path(), Some(STEP), &typed(SKIPS_THE_HOOKS));
    assert_eq!(in_a_lane, std::slice::from_ref(&opened));
    let answer = &opened["hookSpecificOutput"];
    assert!(answer["permissionDecision"].is_null(), "{answer}");
    let said = answer["additionalContext"].as_str().unwrap();
    assert!(said.contains("--no-verify"), "{said}");
    let units: Vec<Value> = fired(state.path())
        .into_iter()
        .inspect(|fired| assert_eq!(fired["answer"], "warn", "{fired}"))
        .filter(|fired| fired["guard"] == "no-verify")
        .map(|fired| fired["unit"].clone())
        .collect();
    assert_eq!(units, [Value::Null, json!(1)]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Refused,
    RunsAndIsCounted,
    RunsUncounted,
}

const SHAPES: [(&str, Shape); 35] = [
    ("{}", Shape::Refused),
    ("{} 2>&1 | tail -20", Shape::Refused),
    ("{} > out.log 2>&1", Shape::Refused),
    ("timeout 600 {}", Shape::Refused),
    ("timeout -k 5 10m {} | tail", Shape::Refused),
    ("timeout -s KILL 600 {}", Shape::Refused),
    ("timeout --signal KILL 600 {} 2>&1 | tail", Shape::Refused),
    ("RUST_BACKTRACE=1 {}", Shape::Refused),
    ("env RUST_BACKTRACE=1 {}", Shape::Refused),
    ("cd <tree> && {}", Shape::Refused),
    ("cd <tree>/crates/lane && {}", Shape::Refused),
    ("cd crates && {}", Shape::Refused),
    ("(cd /tmp && ls); {}", Shape::Refused),
    (
        "cd <tree> && RUST_LOG=debug timeout 9m {} 2>&1 | tail -n 5",
        Shape::Refused,
    ),
    ("{}; echo $?", Shape::Refused),
    ("{} && git status", Shape::Refused),
    ("cargo fmt --all && {}", Shape::Refused),
    ("if ! {}; then echo failed; fi", Shape::Refused),
    ("said=$({} 2>&1); echo \"$said\"", Shape::Refused),
    ("bash -c '{} | tail'", Shape::Refused),
    ("{} one_test", Shape::RunsAndIsCounted),
    ("{} -- one_test 2>&1 | tail", Shape::RunsAndIsCounted),
    ("timeout 600 {} one_test", Shape::RunsAndIsCounted),
    ("{} | grep 'left open", Shape::RunsAndIsCounted),
    ("git commit -m 'Run {}'", Shape::RunsUncounted),
    ("git commit -m \"Run it\n\n{}\n\"", Shape::RunsUncounted),
    (
        "git commit -F - <<'EOF'\nRun it\n\n{}\nEOF",
        Shape::RunsUncounted,
    ),
    ("grep -rn '{}' docs", Shape::RunsUncounted),
    ("rg \"; {}\" docs | head", Shape::RunsUncounted),
    ("cd /tmp && {}", Shape::RunsUncounted),
    ("cd <tree>/.. && {}", Shape::RunsUncounted),
    ("cd \"$(mktemp -d)\" && {}", Shape::RunsUncounted),
    ("env -C /tmp {}", Shape::RunsUncounted),
    ("ssh host {}", Shape::RunsUncounted),
    ("ssh host 'cd /w && {}'", Shape::RunsUncounted),
];

fn counted_by_friction(state: &Path, command: &str) -> bool {
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    let transcript = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": command}}
    ]}});
    test_log::captured_by(layer, || {
        lane::log_session_ended(&lane::SessionEnded {
            unit: tracker::UnitId(1),
            attempt: 2,
            effect: 7,
            job: jobs::JobId(7),
            workspace: &checkout(),
            submit_command: &[],
            said: &lane::Said::Silent,
            transcript: &lane::parse_stream_json(&transcript.to_string()),
        });
    });
    drop(guard);
    let calls = mining::StateLog::open(state)
        .unwrap()
        .calls(None, &[])
        .unwrap();
    let found = mining::friction(&calls);
    assert_eq!(found.coverage.sessions_judged, 1, "{found:#?}");
    found
        .offered_commands
        .iter()
        .any(|used| used.shell_calls > 0)
}

#[test]
fn each_shape_a_command_is_refused_in_is_counted_by_friction_too() {
    let tree = checkout().display().to_string();
    for (shape, wanted) in SHAPES {
        let command = shape.replace("{}", TYPED).replace("<tree>", &tree);
        let state = state_with_a_session_offered(&[job("test", "cargo test")]);
        if wanted == Shape::Refused {
            let said = refused(state.path(), STEP, &command);
            assert!(
                said.contains("with name test and target -p lane --test pull_request_lands,"),
                "{command}: {said}"
            );
        } else {
            passes(state.path(), Some(STEP), &typed(&command));
        }
        assert_eq!(
            counted_by_friction(state.path(), &command),
            wanted != Shape::RunsUncounted,
            "{command}"
        );
        assert_eq!(logged(state.path(), "guard.broke"), [Value::Null; 0]);
    }
}

struct ToolServer(Child);

impl ToolServer {
    fn of(world: &support::World, session: &str) -> ToolServer {
        let mut command = world.usual(&["mcp"]);
        for name in NAMES_THE_SESSION_AROUND {
            command.env_remove(name);
        }
        let mut server = command
            .env("CLAUDE_CODE_SESSION_ID", session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        writeln!(server.stdin.as_mut().unwrap(), "{list}").unwrap();
        let mut said = String::new();
        BufReader::new(server.stdout.as_mut().unwrap())
            .read_line(&mut said)
            .unwrap();
        assert!(said.contains("start_job"), "{said}");
        ToolServer(server)
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn state_sql(state: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(state.join(wf::DATABASE_FILE)).unwrap()
}

#[test]
fn a_session_someone_opened_is_told_the_tool_and_target_and_its_refusal_logs_no_unit() {
    let world = support::World::new();
    let state = world.at("state");
    let _server = ToolServer::of(&world, "s1");
    let tree = checkout().display().to_string();
    let command =
        format!("cd {tree} && cargo test -p lane --test pull_request_lands 2>&1 | tail -20");
    let said = refused_in(&state, None, &command);
    assert!(
        said.contains("Nothing of this call has run")
            && said.contains("start_job (mcp__wf__start_job) with name test and target -p lane --test pull_request_lands,"),
        "{said}"
    );
    let logged = fired(&state);
    let [logged] = logged.as_slice() else {
        panic!("not one refusal in the log: {logged:#?}");
    };
    assert_eq!(logged["session"], "s1");
    for of_a_unit in ["unit", "attempt", "effect"] {
        assert!(logged[of_a_unit].is_null(), "{logged}");
    }
    let said = refused_in(&state, None, "cargo xtask check");
    assert!(said.contains("with check xtask_check,"), "{said}");
    for let_through in [
        "cargo xtask quick",
        &format!("ssh host 'cd {tree} && {TYPED}'"),
        &format!("cd /tmp && {TYPED}"),
    ] {
        passes(&state, None, &typed(let_through));
    }
}

#[test]
fn with_no_tool_server_the_answer_is_a_shell_command_that_starts_the_job_and_is_let_through() {
    let world = support::World::new();
    let state = world.at("state");
    let gate = refused_in(&state, None, "cargo xtask check");
    assert!(
        gate.contains("--slot full-check -- cargo xtask check`"),
        "{gate}"
    );
    let said = refused_in(&state, None, &format!("{TYPED} | tail"));
    assert!(!said.contains("mcp__wf__"), "{said}");
    let start = said.split('`').nth(1).unwrap();
    assert!(
        start.contains(" job start --wait 8h ")
            && start.ends_with(" test -p lane --test pull_request_lands"),
        "{said}"
    );
    passes(&state, None, &typed(start));
    let mut shell = in_the_shell_of(&state, None, start);
    let usual = world.usual(&[]);
    shell.envs(
        usual
            .get_envs()
            .filter_map(|(name, value)| Some((name, value?))),
    );
    let started = support::succeeds(shell);
    let shown = support::answers(world.usual(&["--json", "job", "list"]));
    assert!(
        shown.to_string().contains("pull_request_lands"),
        "{started:?}: {shown}"
    );
}

#[test]
fn a_command_is_refused_while_another_process_still_makes_the_state_database() {
    let world = support::World::new();
    let state = world.at("state");
    std::fs::create_dir_all(&state).unwrap();
    let making = state_sql(&state);
    making
        .execute_batch("PRAGMA journal_mode = WAL; BEGIN IMMEDIATE; CREATE TABLE unit (id INTEGER)")
        .unwrap();
    let said = refused_in(&state, None, "cargo xtask check");
    assert!(
        said.contains("--slot full-check -- cargo xtask check`"),
        "{said}"
    );
    assert_eq!(logged(&state, "guard.broke"), [Value::Null; 0]);
}

#[test]
fn a_session_that_was_cleared_still_has_the_server_its_process_started() {
    let world = support::World::new();
    let state = world.at("state");
    let _server = ToolServer::of(&world, "before");
    let sql = state_sql(&state);
    sql.execute("DELETE FROM opened_session", []).unwrap();
    for session in ["before", "s1"] {
        sql.execute(
            "INSERT INTO opened_session (app, session, checkout, state, reached_by, started_at, seen_at, pid, process_started)
             VALUES ('claude-code', ?1, '/w', 'open', 'both', 0, 0, 7, 7)",
            [session],
        )
        .unwrap();
    }
    let said = refused_in(&state, None, BUILD);
    assert!(said.contains("with name build,"), "{said}");
}

#[test]
fn a_session_that_took_a_unit_is_told_the_tool_only_where_the_tool_would_run_the_command() {
    let world = support::World::new();
    let state = world.at("state");
    wf::add_unit(&state, "Fix the login", "", "issue").unwrap();
    let _server = ToolServer::of(&world, "s1");
    let ask = json!({"may_run": [], "may_start": [job("build", BUILD)]});
    support::session_began(&state, 7, 1, &ask);
    state_sql(&state)
        .execute(
            "UPDATE unit SET state = 'claimed', attempt = 2, holder = 'claude-session-s1', lease_until = 9000000000000 WHERE id = 1",
            [],
        )
        .unwrap();
    let tree = lane::work_tree(&state, tracker::UnitId(1), 2);
    std::fs::create_dir_all(tree.join(".git")).unwrap();
    let in_its_tree = |command: &str| format!("cd {} && {command}", tree.display());

    let said = refused_in(&state, None, &in_its_tree(BUILD));
    assert!(said.contains("with name build,"), "{said}");
    passes(&state, None, &typed(&in_its_tree(CLIPPY)));

    let said = refused_in(&state, None, CLIPPY);
    assert!(said.contains("with name clippy,"), "{said}");
    for shadowed in [BUILD, "cargo xtask check"] {
        let said = refused_in(&state, None, shadowed);
        assert!(
            said.contains("the tree of the unit this session holds")
                && said.contains(&format!("--dir {} ", checkout().display())),
            "{said}"
        );
    }
}
