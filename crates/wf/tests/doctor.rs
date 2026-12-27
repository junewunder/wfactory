#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod terminal;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use terminal::in_a_terminal;
use test_services::command_in_world;

const RUNS_NOTHING_MISSING: &str =
    "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";
const MISSES_A_PROGRAM: &str =
    "format = 1\n\n[check.lint]\ncommand = \"no-such-lint --all\"\ntime = \"1m\"\n";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with(file: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["repo", "machine", "home/.config/wf", "tmp"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(world.at("repo"))
            .status();
        assert!(git.unwrap().success());
        std::fs::write(world.at("repo/wf.toml"), file).unwrap();
        std::fs::write(
            world.at("home/.config/wf/machine.toml"),
            "job_runner = \"supervisor\"\n",
        )
        .unwrap();
        os::write_program(world.at("bin/claude"), "#!/bin/sh\n").unwrap();
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn accepted(file: &str) -> World {
        let world = World::with(file);
        let wf = lane::shell_join(&[String::from(env!("CARGO_BIN_EXE_wf-without-guides"))]);
        world.a_person_types(&format!("{wf} trust"));
        std::fs::remove_dir_all(world.at("repo/.wf")).unwrap();
        world
    }

    fn a_person_types(&self, line: &str) {
        let mut command = self.command("sh");
        command.args(["-c", line]);
        let ran = in_a_terminal(command, "yes");
        assert_eq!(ran.code, Some(0), "{line}: {}", ran.shown);
    }

    fn wf(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf-without-guides"));
        command.args(args).output().unwrap()
    }

    fn doctor(&self) -> (Option<i32>, Value) {
        let ran = self.wf(&["--json", "doctor"]);
        let told = serde_json::from_slice(&ran.stdout);
        (
            ran.status.code(),
            told.unwrap_or_else(|_| panic!("{ran:?}")),
        )
    }

    fn command(&self, program: &str) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(program, &self.at("machine"));
        command
            .current_dir(self.at("repo"))
            .env("HOME", self.at("home"))
            .env("TMPDIR", self.at("tmp"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env_remove("MCP_TIMEOUT")
            .env_remove("XDG_CONFIG_HOME");
        for name in wf::SET_BY_AN_AGENT_APP {
            command.env_remove(name);
        }
        command
    }

    fn pin_wf(&self) -> PathBuf {
        let platform = if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-musl"
        };
        let archive = format!(
            "wf-{}-{}-{platform}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH
        );
        let checksum = "a".repeat(64);
        let released = format!("{checksum}  {archive}.tar.gz\n");
        std::fs::write(self.at("SHA256SUMS"), released).unwrap();
        let wrote = self.wf(&["write-launcher", "../SHA256SUMS"]);
        assert!(wrote.status.success(), "{wrote:?}");
        let entry = json!({"mcpServers": {"wf": {"command": "sh", "args": ["wf.sh", "mcp"]}}});
        std::fs::write(self.at("repo/.mcp.json"), entry.to_string()).unwrap();
        self.at(&format!("home/.cache/wf/{archive}-{checksum}/wf"))
    }
}

fn names_below(folder: &Path) -> Vec<PathBuf> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            names.extend(names_below(&path));
        }
        names.push(path);
    }
    names.sort();
    names
}

#[test]
fn a_working_harness_is_one_line_and_the_repository_gets_no_state() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    let program = world.pin_wf();
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_wf-without-guides"), &program).unwrap();
    let before = names_below(world.dir.path());
    let ran = world.wf(&["doctor"]);
    let said = String::from_utf8(ran.stdout.clone()).unwrap();
    assert_eq!(ran.status.code(), Some(0), "{ran:?}");
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.starts_with("wf: this harness works here: "), "{said}");
    assert!(said.contains("run_check") && said.contains("30s"), "{said}");
    assert!(!world.at("repo/.wf").exists());
    assert_eq!(names_below(world.dir.path()), before);
}

#[test]
fn three_faults_are_told_in_one_run_where_status_stops_at_the_store() {
    let world = World::accepted(MISSES_A_PROGRAM);
    std::fs::create_dir(world.at("repo/.wf")).unwrap();
    std::fs::write(world.at("repo/.wf/state.db"), "no store ".repeat(999)).unwrap();
    std::fs::write(world.at("repo/.mcp.json"), "{,").unwrap();
    let before = names_below(world.dir.path());
    let ran = world.wf(&["--json", "doctor"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(told["works"], false);
    let broken: Vec<&Value> = told["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["stands"] == "broken")
        .collect();
    let about: Vec<&Value> = broken.iter().map(|finding| &finding["about"]).collect();
    assert_eq!(about, ["server", "state directory", "programs"], "{told}");
    for finding in broken {
        let fix = finding["fix"].as_object().unwrap();
        assert!(
            fix.contains_key("run") || fix.contains_key("by_hand"),
            "{finding}"
        );
    }
    assert_eq!(names_below(world.dir.path()), before);
    assert_eq!(world.wf(&["status"]).status.code(), Some(1));
}

#[test]
fn a_harness_file_with_a_mistake_is_told_beside_the_rest() {
    let world = World::with("format = 1\n\n[check.lint]\ntime = 5\n");
    let ran = world.wf(&["doctor"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    for part in [
        "broken   checkout: ",
        "wf.toml:4: check.lint.time",
        "unknown  programs: the checks, jobs and tools of wf.toml",
        "working  jobs: ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

fn about<'a>(told: &'a Value, about: &str) -> &'a Value {
    let mut findings = told["findings"].as_array().unwrap().iter();
    findings.find(|finding| finding["about"] == about).unwrap()
}

#[test]
fn a_file_held_back_is_broken_until_a_person_types_the_line_doctor_names() {
    for file in [RUNS_NOTHING_MISSING, MISSES_A_PROGRAM] {
        let world = World::with(file);
        world.pin_wf();
        let before = names_below(world.dir.path());
        let (code, told) = world.doctor();
        assert_eq!(code, Some(1), "{told}");
        let checkout = about(&told, "checkout");
        assert_eq!(checkout["stands"], "broken", "{told}");
        let evidence = checkout["evidence"].as_str().unwrap();
        assert!(evidence.contains("held back: nobody"), "{evidence}");
        assert_eq!(about(&told, "programs")["stands"], "unknown", "{told}");
        assert_eq!(names_below(world.dir.path()), before);

        let how = checkout["fix"]["by_hand"].as_str().unwrap();
        let (who, line) = how.split_once(": ").unwrap();
        assert!(who.starts_with("A person has to"), "{how}");
        world.a_person_types(line);
        let (_, told) = world.doctor();
        assert_eq!(about(&told, "checkout")["stands"], "working", "{told}");
        let is_missing = file == MISSES_A_PROGRAM;
        let programs = if is_missing { "broken" } else { "working" };
        assert_eq!(about(&told, "programs")["stands"], programs, "{told}");
    }
}

#[test]
fn a_file_whose_acceptance_cannot_be_read_is_unknown_and_no_line_is_named_that_would_fail() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    for record in names_below(&world.at("machine/trusted")) {
        std::fs::write(record, "{,").unwrap();
    }
    let (_, told) = world.doctor();
    let checkout = about(&told, "checkout");
    assert_eq!(checkout["stands"], "unknown", "{told}");
    let evidence = checkout["evidence"].as_str().unwrap();
    for part in ["held back", "cannot read "] {
        assert!(evidence.contains(part), "{part}: {evidence}");
    }
    assert_eq!(about(&told, "programs")["stands"], "unknown", "{told}");
}

impl World {
    fn launcher(&self, script: &str) {
        let entry = json!({"mcpServers": {
            "other": {"command":"sh", "args":["-c", "touch \"$HOME/other\""]},
            "wf": {"command":"sh", "args":["-c", script, "launcher", "one argument"],
                    "env":{"PROGRAM":env!("CARGO_BIN_EXE_wf-without-guides"),"GIVEN":"two words"}}
        }});
        std::fs::write(self.at("repo/.mcp.json"), entry.to_string()).unwrap();
    }
}

#[test]
fn the_session_finds_only_the_checks_on_the_launchers_path_and_leaves_the_log_alone() {
    let world = World::accepted(MISSES_A_PROGRAM);
    os::write_program(
        world.at("bin/no-such-lint"),
        "#!/bin/sh\ntouch ran-the-check\n",
    )
    .unwrap();
    let made = world.wf(&["tracker", "add", "before"]);
    assert!(made.status.success(), "{made:?}");
    let log = world.at("repo/.wf/log.db");
    let before = std::fs::read(&log).unwrap();
    let start = r#"exec "$PROGRAM" --state-dir .wf mcp"#;
    world.launcher(start);
    let (code, told) = world.doctor();
    assert_eq!(code, Some(1), "{told}");
    assert_eq!(about(&told, "programs")["stands"], "working", "{told}");
    let session = about(&told, "session");
    assert_eq!(session["stands"], "broken", "{told}");
    let evidence = session["evidence"].as_str().unwrap();
    for part in [
        "run_check",
        "check lint",
        "no-such-lint",
        "PATH",
        world.at("bin").to_str().unwrap(),
    ] {
        assert!(evidence.contains(part), "{part}: {told}");
    }
    world.launcher(&format!(
        r#"export PATH="$HOME/../bin:$PATH"
{start}"#
    ));
    let (code, told) = world.doctor();
    assert_eq!(code, Some(0), "{told}");
    assert_eq!(about(&told, "session")["stands"], "working", "{told}");
    assert!(!world.at("repo/ran-the-check").exists());
    assert!(!world.at("home/other").exists());
    assert!(
        std::fs::read(log).unwrap() == before,
        "doctor must keep its session out of the owner's log"
    );
}

#[test]
fn the_exact_entry_runs_from_the_session_folder_and_lists_the_tools_it_received() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    std::fs::create_dir(world.at("repo/below")).unwrap();
    world.launcher(
        r#"
[ "$1" = "one argument" ] && [ "$GIVEN" = "two words" ] || exit 1
[ -z "$SHELL_ONLY" ] && [ -f ../wf.toml ] || exit 2
read -r line && case "$line" in *'"method":"initialize"'*) ;; *) exit 3 ;; esac
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}'
read -r line && case "$line" in *notifications/initialized*) ;; *) exit 4 ;; esac
read -r line && case "$line" in *tools/list*) ;; *) exit 5 ;; esac
echo '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"first"},{"name":"second"}]}}'
sleep 60
"#,
    );
    let ran = world
        .command(env!("CARGO_BIN_EXE_wf-without-guides"))
        .current_dir(world.at("repo/below"))
        .env("SHELL_ONLY", "from this shell")
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap();
    let session = about(&told, "session");
    assert_eq!(session["stands"], "working", "{told}");
    let evidence = session["evidence"].as_str().unwrap();
    for part in ["first", "second", "ms", "30s"] {
        assert!(evidence.contains(part), "{part}: {told}");
    }
    assert!(!world.at("home/other").exists());
}

#[test]
fn a_launcher_over_the_client_limit_is_ended_with_its_child() {
    use rustix::process::{Pid, test_kill_process};
    let world = World::accepted(RUNS_NOTHING_MISSING);
    world.launcher("sleep 60 & echo $$ $! > started; wait");
    let ran = world
        .command(env!("CARGO_BIN_EXE_wf-without-guides"))
        .env("MCP_TIMEOUT", "400")
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap();
    let session = about(&told, "session");
    assert_eq!(session["stands"], "broken", "{told}");
    for part in ["too slow", " ms", "400ms"] {
        assert!(
            session["evidence"].as_str().unwrap().contains(part),
            "{part}: {told}"
        );
    }
    let started = std::fs::read_to_string(world.at("repo/started")).unwrap();
    assert_eq!(started.split_whitespace().count(), 2);
    for number in started.split_whitespace() {
        let pid = Pid::from_raw(number.parse().unwrap()).unwrap();
        assert!(
            test_kill_process(pid).is_err(),
            "end the launcher and everything it starts, {pid} remains"
        );
    }
}

#[test]
fn a_line_before_initialize_is_named_even_if_a_reply_follows() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    world.launcher(r#"echo 'building for the first time'; exec "$PROGRAM" mcp"#);
    let (code, told) = world.doctor();
    assert_eq!(code, Some(1), "{told}");
    let session = about(&told, "session");
    assert_eq!(session["stands"], "broken", "{told}");
    assert!(
        session["evidence"]
            .as_str()
            .unwrap()
            .contains("building for the first time"),
        "{told}"
    );
}

#[test]
fn a_stand_in_that_lists_no_tools_does_not_pass_for_a_working_harness() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    world.pin_wf();
    let (code, told) = world.doctor();
    assert_eq!(code, Some(1), "{told}");
    let session = about(&told, "session");
    assert_eq!(session["stands"], "broken", "{told}");
    assert!(
        session["evidence"]
            .as_str()
            .unwrap()
            .contains("tools: none"),
        "{told}"
    );
    assert!(
        session["fix"]["by_hand"]
            .as_str()
            .unwrap()
            .contains("sh wf.sh get"),
        "{told}"
    );
}

#[test]
fn a_build_that_finishes_before_tools_list_replaces_the_stand_ins_first_message() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    for (tool, expected) in [
        (json!({"name":"run_check"}), "working"),
        (
            json!({"name":"build_harness","description":"build failed"}),
            "broken",
        ),
    ] {
        world.launcher(&format!(r#"
read -r init
echo '{{"jsonrpc":"2.0","id":1,"result":{{"serverInfo":{{"version":"stand-in"}},"instructions":"The harness is being built"}}}}'
read -r ready
read -r list
echo '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[{tool}]}}}}'
"#));
        let (_, told) = world.doctor();
        let session = about(&told, "session");
        assert_eq!(session["stands"], expected, "{session}");
        assert!(!session.to_string().contains("is being built"), "{session}");
        if expected == "broken" {
            assert_eq!(session["fix"]["by_hand"], "build failed");
        }
    }
}

#[test]
fn the_session_needs_the_missing_wf_that_moved_the_store_even_with_the_pin_cached() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    let program = world.pin_wf();
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_wf-without-guides"), program).unwrap();
    let made = world.wf(&["tracker", "add", "before"]);
    assert!(made.status.success(), "{made:?}");
    let database = world.at("repo/.wf/state.db");
    let changed = rusqlite::Connection::open(&database)
        .unwrap()
        .execute(
            "UPDATE meta SET value = json_set(value, '$.version', '9.9.9', '$.packed_as', NULL) WHERE key = ?1",
            ["schema_wf"],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let before = std::fs::read(&database).unwrap();
    let (code, told) = world.doctor();
    let session = about(&told, "session");
    assert_eq!(session["stands"], "broken", "{told}");
    assert_eq!(code, Some(1), "{told}");
    assert!(
        session["evidence"]
            .as_str()
            .unwrap()
            .contains("tools: none"),
        "{told}"
    );
    assert!(
        session["fix"]["by_hand"]
            .as_str()
            .unwrap()
            .contains("wf 9.9.9 is not on this machine"),
        "{told}"
    );
    assert!(
        std::fs::read(database).unwrap() == before,
        "leave the moved store untouched"
    );
}

#[test]
fn the_app_expands_the_command_arguments_and_environment_before_starting_the_server() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    std::os::unix::fs::symlink("/bin/sh", world.at("home/shell")).unwrap();
    std::fs::write(
        world.at("repo/start"),
        r#"
[ "$GIVEN" = "$HOME/two words" ] || exit 1
exec "$PROGRAM" "$@"
"#,
    )
    .unwrap();
    let entry = json!({"mcpServers":{"wf":{
        "command":"${HOME}/shell",
        "args":["${CLAUDE_PROJECT_DIR:-.}/start", "mcp"],
        "env":{"PROGRAM":env!("CARGO_BIN_EXE_wf-without-guides"), "GIVEN":"${HOME}/${SHELL_ONLY:-two words}"}
    }}});
    std::fs::write(world.at("repo/.mcp.json"), entry.to_string()).unwrap();
    let ran = world
        .command(env!("CARGO_BIN_EXE_wf-without-guides"))
        .env("SHELL_ONLY", "from this shell")
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(about(&told, "session")["stands"], "working", "{told}");
    assert!(ran.status.success(), "{told}");
}

#[test]
fn an_unknown_app_variable_is_named_before_the_launcher_can_run() {
    let world = World::accepted(RUNS_NOTHING_MISSING);
    world.launcher("touch started; echo ${APP_FOLDER}");
    let (_, told) = world.doctor();
    let session = about(&told, "session");
    assert_eq!(session["stands"], "unknown", "{told}");
    assert!(
        session["evidence"].as_str().unwrap().contains("APP_FOLDER"),
        "{told}"
    );
    assert!(!world.at("repo/started").exists());
}

#[test]
fn a_held_back_harness_starts_nothing() {
    let world = World::with(RUNS_NOTHING_MISSING);
    world.launcher("touch started");
    let (_, told) = world.doctor();
    assert_eq!(about(&told, "session")["stands"], "unknown", "{told}");
    assert!(!world.at("repo/started").exists());
}
