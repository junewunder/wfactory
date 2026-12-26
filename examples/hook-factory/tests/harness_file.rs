#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");
const TOKEN: &str = concat!("gh", "p_Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
const ONE_CHECK: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";
const A_MISTAKE: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = 5\n";
const ITS_LINE: &str = "wf.toml:5: check.lint.time: ";
const TAKES_A_NAME_OF_THE_FACTORY: &str =
    "format = 1\n\n[check.types]\ncommand = \"true\"\ntime = \"1m\"\n";
const COMMIT: [&str; 2] = ["git-hook", "pre-commit"];
const REFUSED_BY_A_GIT_HOOK: i32 = 77;
const OF_THE_UNITS_SESSION: [(&str, &str); 3] =
    [("WF_UNIT", "1"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "1")];
const SET_BY_WHO_RUNS_THE_TESTS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "GIT_INDEX_FILE",
    "OPENCODE",
    "T3CODE_THREAD_ID",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_ITS_OWN_GIT",
    "WF_REVIEW",
    "WF_STATE_DIR",
    "WF_SUBMIT",
    "WF_UNIT",
];

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(".gitignore", ".wf\n");
        world
    }

    fn holding(file: &str) -> World {
        let world = World::new();
        world.put("wf.toml", file);
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).unwrap();
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        for name in SET_BY_WHO_RUNS_THE_TESTS {
            command.env_remove(name);
        }
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOOK_READS_WF_TOML", "1")
            .env("HOOK_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn git(&self, args: &[&str]) {
        let ran = self.command("git", args).output().unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn factory(&self, args: &[&str], set: &[(&str, &str)], input: &str) -> Output {
        let mut command = self.command(FACTORY, args);
        let mut child = command.envs(set.iter().copied()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn hears(&self, set: &[(&str, &str)], run: &str) -> Value {
        let input = json!({
            "session_id": "s1",
            "cwd": self.repo(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": run},
        });
        let ran = self.factory(&["hook", "claude-code"], set, &input.to_string());
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null)
    }
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn a_guard_refuses_through_hook_whatever_is_wrong_with_the_file_and_the_session_hears_it_once() {
    let types_of_its_own = [("HOOK_LEFT_UNCHECKED", "1")];
    for (world, set, mistake) in [
        (World::holding(A_MISTAKE), &[][..], ITS_LINE),
        (World::new(), &[], "write one, starting with format = 1"),
        (
            World::holding(TAKES_A_NAME_OF_THE_FACTORY),
            &types_of_its_own,
            "two of the owner's checks are named \"types\", at wf.toml:3 and examples/hook-factory/src/main.rs:",
        ),
    ] {
        let first = world.hears(set, "shred --all");
        let answer = &first["hookSpecificOutput"];
        assert_eq!(answer["permissionDecision"], "deny", "{first}");
        let told = answer["additionalContext"].as_str().unwrap_or_default();
        assert!(told.contains(mistake), "{first}");
        let again = world.hears(set, "shred --all");
        assert_eq!(again["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(!again.to_string().contains("wf.toml"), "{again}");
    }
}

#[test]
fn another_mistake_in_the_file_is_told_and_a_file_without_one_is_not() {
    let world = World::holding(ONE_CHECK);
    assert_eq!(world.hears(&[], "ls"), Value::Null);
    world.put("wf.toml", A_MISTAKE);
    assert!(world.hears(&[], "ls").to_string().contains(ITS_LINE));
    world.put("wf.toml", &A_MISTAKE.replace("lint", "types"));
    let told = world.hears(&[], "ls").to_string();
    assert!(told.contains("check.types.time"), "{told}");
}

#[test]
fn a_guard_refuses_through_git_hook_and_a_commit_that_goes_on_hears_that_checks_are_unread() {
    let world = World::holding(A_MISTAKE);
    let guarded = [
        ("HOOK_PACKS", "guards=sent-secret"),
        ("HOOK_REFUSES_UNCHECKED", "1"),
    ];
    world.put("notes", "a lamp\n");
    world.git(&["add", "notes"]);
    let goes_on = world.factory(&COMMIT, &guarded, "");
    assert_eq!(goes_on.status.code(), Some(0), "{goes_on:?}");
    let told = said(&goes_on);
    assert!(
        told.contains("could not be looked up") && told.contains(ITS_LINE),
        "{told}"
    );
    world.put("notes", TOKEN);
    world.git(&["add", "notes"]);
    let refused = world.factory(&COMMIT, &guarded, "");
    assert_eq!(
        refused.status.code(),
        Some(REFUSED_BY_A_GIT_HOOK),
        "{refused:?}"
    );
}

#[test]
fn a_factory_that_proves_new_tests_with_the_files_checks_tells_the_files_mistake() {
    let world = World::holding(A_MISTAKE);
    let proves = [("HOOK_PROVES_NEW_TESTS", "1")];
    for command in ["mcp", "status"] {
        let refused = world.factory(&[command], &proves, "");
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        let why = said(&refused);
        assert!(why.contains(ITS_LINE), "{why}");
        assert!(!why.contains("proves_new_tests"), "{why}");
    }
    let added = world.factory(&["tracker", "add", "a lamp"], &proves, "");
    assert!(added.status.success(), "{added:?}");
    let answer = world.hears(&proves, "shred --all");
    assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[test]
fn a_units_session_has_its_tools_whatever_is_wrong_with_the_file_and_one_with_no_unit_has_none() {
    let world = World::holding(A_MISTAKE);
    for args in [
        &["tracker", "add", "a lamp"][..],
        &["tracker", "claim", "--holder", "lane"],
    ] {
        let ran = world.factory(args, &[], "");
        assert!(ran.status.success(), "{ran:?}");
    }
    rusqlite::Connection::open(world.repo().join(".wf/state.db"))
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'session', ?1, 0)",
            [json!({"prompt": "Light it.", "time_limit": "PT10M", "may_run": []}).to_string()],
        )
        .unwrap();
    let asks = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let asks = format!("{asks}\n");
    let served = world.factory(&["mcp"], &OF_THE_UNITS_SESSION, &asks);
    let reply: Value =
        serde_json::from_slice(&served.stdout).unwrap_or_else(|_| panic!("{served:?}"));
    let tools = reply["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "submit"), "{reply}");
    let refused = world.factory(&["mcp"], &[], &asks);
    assert!(said(&refused).contains(ITS_LINE), "{refused:?}");
}

#[test]
fn a_private_file_adds_to_a_factory_in_rust_whether_or_not_it_reads_the_repositorys() {
    let world = World::new();
    let ran = |args: &[&str]| {
        let mut command = world.command(FACTORY, args);
        command
            .env_remove("HOOK_READS_WF_TOML")
            .env("HOOK_LEFT_UNCHECKED", "1");
        command.env("HOME", world.dir.path()).output().unwrap()
    };
    let set_up = ran(&["setup", "--private"]);
    assert!(set_up.status.success(), "{set_up:?}");
    let said = String::from_utf8(set_up.stdout).unwrap();
    assert!(said.contains("own factory hook-factory adds"), "{said}");
    assert!(!world.repo().join(".wf/private/wf.sh").exists());
    world.put(".wf/private/wf.toml", ONE_CHECK);
    let checked = ran(&["run-check", "lint"]);
    assert!(checked.status.success(), "{checked:?}");
    let shared = ran(&["setup", "--share"]);
    let why = String::from_utf8(shared.stderr).unwrap();
    assert!(why.contains("Factory::reads_wf_toml"), "{why}");
    assert!(!world.repo().join("wf.toml").exists());

    world.put(".wf/private/wf.toml", TAKES_A_NAME_OF_THE_FACTORY);
    let refused = ran(&["status"]);
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(
        why.contains("the code of the factory hook-factory and in") && why.contains("check.types"),
        "{why}"
    );
}
