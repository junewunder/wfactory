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
const GUARDS: &str = r#"format = 1

[check.lint]
command = "true"
time = "1m"

[[guard]]
name = "no-pkill-by-pattern"
commands = ["pkill -f"]
answer = "refuse"
reason = "It ends processes of other people too"
instead = { check = "lint" }

[[guard]]
name = "no-reason"
commands = ["mothball"]
answer = "refuse"
instead = "Fold by hand."

[[guard]]
name = "slow-build"
commands = ["make all"]
answer = "warn"
reason = "It takes an hour."
instead = "Build one part."
"#;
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

fn submodule_of_factory(world: &World) -> PathBuf {
    std::fs::create_dir_all(world.repo().join("examples/hook-factory")).unwrap();
    world.put("examples/hook-factory/Cargo.toml", "");
    world.git(&["init", "-q", "module"]);
    world.git(&[
        "-C",
        "module",
        "-c",
        "user.name=a",
        "-c",
        "user.email=a@example.com",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "seed",
        "--allow-empty",
    ]);
    world.git(&["submodule", "add", "-q", "./module", "module"]);
    world.repo().join("module")
}

#[test]
fn a_factory_started_in_a_submodule_reads_the_file_beside_its_own_code() {
    let world = World::holding(&ONE_CHECK.replace("true", "test -f wf.toml"));
    let module = submodule_of_factory(&world);
    let ran = world
        .command(FACTORY, &["run-check", "lint"])
        .current_dir(&module)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(world.repo().join(".wf/log.db").exists());
    assert!(!module.join(".wf").exists());
}

#[test]
fn manage_the_factory_from_its_own_checkout_and_leave_the_submodule_without_state() {
    let world = World::holding(ONE_CHECK);
    let module = submodule_of_factory(&world);
    for reads_file in [false, true] {
        for args in [
            &["update", "--check"][..],
            &["update"],
            &["install"],
            &["mcp", "--install"],
            &["setup", "--private"],
            &["remove", "--yes"],
        ] {
            let mut command = world.command(FACTORY, args);
            if !reads_file {
                command.env_remove("HOOK_READS_WF_TOML");
            }
            let ran = command
                .current_dir(&module)
                .env("HOME", world.dir.path())
                .output()
                .unwrap();
            assert!(
                !module.join(".wf").exists(),
                "refuse {args:?} before creating state: {ran:?}"
            );
            assert!(!ran.status.success(), "{args:?}: {ran:?}");
            let why = said(&ran);
            assert!(
                why.contains(world.repo().to_str().unwrap()),
                "{args:?}: {why}"
            );
            if args == ["setup", "--private"] {
                assert!(why.contains("wf setup --private"), "{why}");
            }
        }
    }
    assert!(!world.repo().join(".wf").exists());
    assert_eq!(
        std::fs::read_to_string(world.repo().join("wf.toml")).unwrap(),
        ONE_CHECK
    );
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
            "two of the checks for sessions someone opened are named \"types\", at wf.toml:3 and examples/hook-factory/src/main.rs:",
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

#[test]
fn a_guard_of_the_file_judges_what_a_call_runs_and_never_the_words_in_it() {
    let world = World::holding(GUARDS);
    for stopped in [
        "cd x && pkill -f node",
        "pkill -9 -f node",
        "sudo /usr/bin/pkill -f node",
        "sh -c 'pkill -f node'",
    ] {
        let heard = world.hears(&[], stopped);
        let answer = &heard["hookSpecificOutput"];
        assert_eq!(answer["permissionDecision"], "deny", "{stopped}: {heard}");
        let why = answer["permissionDecisionReason"].as_str().unwrap();
        for said in [
            "It ends processes of other people too.",
            "Run the check lint instead, with the tool run_check.",
        ] {
            assert!(why.contains(said), "{why}");
        }
    }
    for passes in [
        "echo \"never pkill -f\"",
        "cat > rules.md <<'EOF'\nnever pkill -f\npkill -f node\nEOF",
        "git log --grep pkill",
        "git commit -m 'Say why not to pkill -f node'",
        "pkill node",
        "mothball",
    ] {
        assert_eq!(world.hears(&[], passes), Value::Null, "{passes}");
    }
    let warned = world.hears(&[], "make -j4 all");
    let answer = &warned["hookSpecificOutput"];
    assert_eq!(answer["permissionDecision"], Value::Null, "{warned}");
    let told = answer["additionalContext"].as_str().unwrap();
    assert!(told.contains("It takes an hour. Build one part."), "{told}");
}

#[test]
fn a_file_without_a_guard_puts_none_in_force() {
    let world = World::holding(ONE_CHECK);
    let listed = |set: &[(&str, &str)]| {
        let mut command = world.command(FACTORY, &["--json", "guards", "list"]);
        let ran = command.env_remove("HOOK_GUARDS").envs(set.iter().copied());
        let ran = ran.output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let shown: Value = serde_json::from_slice(&ran.stdout).unwrap();
        shown["guards"].as_array().unwrap().len()
    };
    assert_eq!(listed(&[]), 0);
    world.put("wf.toml", GUARDS);
    assert!(listed(&[]) > 0);
}

#[test]
fn a_guard_with_a_name_of_the_factorys_own_and_guides_its_code_does_not_give_are_told() {
    let taken = GUARDS
        .replace("no-pkill-by-pattern", "Sent-Secret")
        .replace("format = 1", "format = 1\nguides = true");
    let world = World::holding(&taken);
    let wrong = |set: &[(&str, &str)]| {
        let added = world.factory(&["tracker", "add", "a lamp"], set, "");
        assert!(added.status.success(), "{added:?}");
        let ran = world.factory(&["--json", "status"], set, "");
        assert!(ran.status.success(), "{ran:?}");
        let shown: Value = serde_json::from_slice(&ran.stdout).unwrap();
        shown["wrong_in_wf_toml"].to_string()
    };
    let own = ("HOOK_PACKS", "guards=sent-secret");
    let told = wrong(&[own]);
    for said in [
        "guard Sent-Secret: another guard",
        "call guides::register in its code",
        "guard.reason: this is missing",
    ] {
        assert!(told.contains(said), "{told}");
    }
    let told = wrong(&[("HOOK_GUIDES", "every")]);
    assert!(told.contains("guard.reason"), "{told}");
    assert!(!told.contains("guides::register"), "{told}");
    assert!(!told.contains("Sent-Secret"), "{told}");
}
