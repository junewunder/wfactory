#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_own-runner");
const SUPERVISED: &str = "WF_TEST_SUPERVISES_ITS_JOBS";
const UNDER_SYSTEMD: &str = "WF_TEST_ASKS_THE_SERVICE_MANAGER";
const NO_MANAGER: &str = "WF_TEST_HAS_NO_MANAGER";
const MEMORY: &str = "MemTotal: 33554432 kB\nMemAvailable: 67108864 kB\n";
const GIB: u64 = 1 << 30;
const STARTS_IT_OUTSIDE_THE_SLICE: &str = r#"for word do
shift
case $word in --slice=*) echo "$word" > "$HOME/left-out-the-slice"; continue;; esac
set -- "$@" "$word"
done
PATH=${PATH#*:}
exec systemd-run "$@""#;
const LONGEST_FOR_A_JOB_IN_SECS: &str = "120";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir };
        std::fs::create_dir_all(world.at("a")).unwrap();
        std::fs::write(world.at("meminfo"), MEMORY).unwrap();
        world.has_program(
            "bin/cargo",
            "echo \"built in $PWD with $*\" >> \"$HOME/built\"\necho one; echo two",
        );
        world.has_program("bin/simulate", "true");
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn has_program(&self, name: &str, body: &str) {
        os::write_program(self.at(name), format!("#!/bin/sh\n{body}\n")).unwrap();
    }

    fn told(&self, words: &[&str], runner: &str, stdin: Stdio) -> Output {
        let path = std::env::var("PATH").unwrap();
        let told = command_in_world(words[0], self.dir.path())
            .args(&words[1..])
            .current_dir(self.at(""))
            .env(runner, "1")
            .env("HOME", self.at(""))
            .env("SHELL", "/bin/sh")
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("WF_STATE_DIR", self.at("state"))
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(stdin)
            .output()
            .unwrap();
        assert!(told.status.success(), "{words:?}: {told:?}");
        told
    }

    fn tells(&self, words: &[&str]) -> Output {
        self.told(words, SUPERVISED, Stdio::null())
    }

    fn asked(&self, command: &str) -> PathBuf {
        let input = json!({
            "session_id": "0193b3c4-heavy",
            "cwd": self.at(""),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let asked = self.at("asked.json");
        std::fs::write(&asked, input.to_string()).unwrap();
        asked
    }

    fn answer_with(&self, command: &str, runner: &str) -> Value {
        let asked = std::fs::File::open(self.asked(command)).unwrap();
        let output = self.told(&[FACTORY, "hook", "claude-code"], runner, asked.into());
        self.nothing_broke();
        read(&output.stdout)
    }

    fn answer_inside(&self, starter: &[&str], runner: &str) -> Value {
        let as_text = |path: &Path| path.display().to_string();
        let answered = self.at("answered");
        let set = |name: &str, value: &str| format!("{name}={value}");
        let path = std::env::var("PATH").unwrap();
        let variables = [
            set(runner, "1"),
            set(os::ADMISSION_DIR_ENV, &as_text(self.dir.path())),
            set("WF_STATE_DIR", &as_text(&self.at("state"))),
            set("HOME", &as_text(&self.at(""))),
            set("PATH", &path),
        ];
        let asks = "answered=$1 asked=$2; shift 2; exec env \"$@\" < \"$asked\" > \"$answered\"";
        let mut words: Vec<&str> = [starter, &["sh", "-c", asks, "sh"]].concat();
        let files = [&answered, &self.asked("cargo build")].map(|file| as_text(file));
        words.extend(files.iter().chain(&variables).map(String::as_str));
        words.extend([FACTORY, "hook", "claude-code"]);
        self.told(&words, runner, Stdio::null());
        self.nothing_broke();
        read(&std::fs::read(answered).unwrap())
    }

    fn nothing_broke(&self) {
        let log = self.tells(&[FACTORY, "log", "--json"]);
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
    }

    fn refusal(&self, command: &str) -> Option<String> {
        let said = self.answer_with(command, SUPERVISED);
        if said.is_null() {
            return None;
        }
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(
            said["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }

    fn ran_as_a_job(&self, command: &[&str], peak: u64) {
        let words = [&[FACTORY, "job", "run", "--"], command].concat();
        self.tells(&words);
        let state = rusqlite::Connection::open(self.at("state/state.db")).unwrap();
        let changed = state
            .execute(
                "UPDATE job SET ending = json_set(ending, '$.memory_peak', ?1, '$.memory_held_peak', ?1)
                 WHERE id = (SELECT max(id) FROM job)",
                [i64::try_from(peak).unwrap()],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
}

fn read(answer: &[u8]) -> Value {
    if answer.is_empty() {
        return Value::Null;
    }
    let said: Value = serde_json::from_slice(answer).unwrap();
    said["hookSpecificOutput"].clone()
}

fn line_offered(refusal: &str) -> &str {
    refusal
        .lines()
        .find(|line| line.contains(" job run -- "))
        .unwrap_or_else(|| panic!("no job line in {refusal}"))
}

fn typed(world: &World, line: &str) -> Output {
    world.tells(&["sh", "-c", line])
}

#[test]
fn a_listed_build_is_refused_and_the_line_offered_builds_the_same_in_the_same_folder() {
    let world = World::new();
    let refused = world
        .refusal("cd a && cargo build --release 2>&1 | tail -1")
        .unwrap();
    let ran = typed(&world, line_offered(&refused));
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(said.contains("two") && !said.contains("one\n"), "{said}");
    let built = std::fs::read_to_string(world.at("built")).unwrap();
    let folder = world.at("a").display().to_string();
    assert_eq!(built, format!("built in {folder} with build --release\n"));

    for passes in ["cargo build --help", "cargo --version", "ls a"] {
        assert_eq!(world.refusal(passes), None, "{passes}");
    }
    assert_eq!(world.refusal(line_offered(&refused)), None);
}

#[test]
fn the_refusal_explains_how_one_run_without_the_pipe_lets_the_command_pass() {
    let world = World::new();
    let piped = "cargo test one_small_test 2>&1 | tail -3";
    world.ran_as_a_job(&["sh", "-c", piped], GIB);
    let refused = world.refusal(piped).unwrap();
    assert!(
        refused.contains("One successful run as a job without the pipe")
            && refused.contains("less than 1/8"),
        "{refused}"
    );
    assert!(line_offered(&refused).contains(piped), "{refused}");
    world.ran_as_a_job(&["cargo", "test", "one_small_test"], GIB);
    assert_eq!(world.refusal(piped), None);
}

#[test]
fn earlier_runs_decide_whatever_the_factory_lists() {
    let world = World::new();
    assert_eq!(world.refusal("simulate all"), None);
    for _ in 0..3 {
        world.ran_as_a_job(&["simulate", "all"], 5 * GIB);
    }
    let refused = world.refusal("simulate all").unwrap();
    assert!(refused.contains("it held 5.0 GiB"), "{refused}");
    assert!(line_offered(&refused).ends_with("job run -- simulate all"));

    assert!(world.refusal("cargo test one_small_test").is_some());
    world.ran_as_a_job(&["cargo", "test", "one_small_test"], GIB);
    assert_eq!(world.refusal("cargo test one_small_test"), None);
    assert!(world.refusal("cargo test").is_some());
}

#[test]
fn while_the_store_is_upgraded_the_list_alone_decides_and_earlier_runs_count_again_after_it() {
    let light = "cargo test one_small_test";
    for last in ["run_environment", "opened_session"] {
        let world = World::new();
        world.ran_as_a_job(&["simulate", "all"], 5 * GIB);
        world.ran_as_a_job(&["cargo", "test", "one_small_test"], GIB);
        let database = world.at("state/state.db");
        let id = store::identify(&database).unwrap().id;
        store::rewrite_as_of(&database, last).unwrap();

        let mut offered = None;
        store::Store::open_to_move_the_run(&database, id, &mut |_| {
            assert_eq!(world.refusal("simulate all"), None, "{last}");
            offered = world.refusal(light);
            Ok(())
        })
        .unwrap();
        let offered = offered.unwrap();
        assert!(
            offered.contains("the factory lists it as heavy"),
            "{offered}"
        );

        let refused = world.refusal("simulate all").unwrap();
        assert!(refused.contains("it held 5.0 GiB"), "{refused}");
        assert_eq!(world.refusal(light), None, "{last}");
        typed(&world, line_offered(&offered));
        let built = std::fs::read_to_string(world.at("built")).unwrap();
        assert_eq!(
            built.matches("with test one_small_test\n").count(),
            2,
            "{built}"
        );
        world.nothing_broke();
    }
}

#[test]
fn where_a_server_follows_in_the_background_the_job_line_goes_before_the_heavy_part_alone() {
    let world = World::new();
    let refused = world
        .refusal("cargo build && ./server & echo began")
        .unwrap();
    let says = "put the job line before `cargo build`: ";
    let line = refused
        .lines()
        .find_map(|line| line.split_once(says))
        .map(|(_, line)| line)
        .unwrap_or_else(|| panic!("no {says:?} in {refused}"));
    let split = format!("{line} cargo build && ./server & echo began");
    assert_eq!(world.refusal(&split), None);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc which job a process runs in"
)]
fn nothing_is_refused_inside_a_job() {
    let world = World::new();
    assert!(world.refusal("cargo build").is_some());
    let in_a_job = [
        "timeout",
        LONGEST_FOR_A_JOB_IN_SECS,
        FACTORY,
        "job",
        "run",
        "--",
    ];
    let answer = world.answer_inside(&in_a_job, SUPERVISED);
    assert_eq!(answer, Value::Null, "{SUPERVISED}");
    world.has_program("bin/systemd-run", STARTS_IT_OUTSIDE_THE_SLICE);
    let answer = world.answer_inside(&in_a_job, UNDER_SYSTEMD);
    assert_eq!(answer, Value::Null, "a job started without the slice");
    assert!(
        world.at("left-out-the-slice").exists(),
        "the job was started by another systemd-run than the one that leaves out the slice"
    );
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts services under systemd")]
fn a_service_wf_did_not_start_is_refused_as_outside_a_job_whatever_its_name_and_slice() {
    let world = World::new();
    let folder = world.at("").display().to_string();
    let in_a_service = [
        "systemd-run",
        "--user",
        "--quiet",
        "--collect",
        "--working-directory",
        &folder,
        "-p",
        "Type=oneshot",
    ];
    let own = std::process::id();
    let unrelated = format!("--unit=sample-agent-{own}");
    let named_as_a_job = format!("--unit=wf-{own:08x}-7");
    let among_jobs = format!("--slice={}", os::JOBS_SLICE);
    let elsewhere = "--slice=app.slice";
    for (runner, service, slice) in [
        (SUPERVISED, &unrelated, elsewhere),
        (UNDER_SYSTEMD, &unrelated, &among_jobs),
        (UNDER_SYSTEMD, &named_as_a_job, elsewhere),
        (UNDER_SYSTEMD, &named_as_a_job, &among_jobs),
    ] {
        let starter = [&in_a_service[..], &[service, slice]].concat();
        let said = world.answer_inside(&starter, runner);
        assert_eq!(
            said["permissionDecision"], "deny",
            "{runner}: wf reserved no room for {service} {slice}, so a heavy command in it must wait: {said}"
        );
    }
}

#[test]
fn where_jobs_cannot_start_a_heavy_command_is_only_warned_about() {
    let world = World::new();
    let said = world.answer_with("cargo build", NO_MANAGER);
    assert_ne!(said["permissionDecision"], "deny", "{said}");
    let warned = said["additionalContext"].as_str().unwrap();
    assert!(
        warned.contains("cannot start a job on this machine (no bus here)"),
        "{warned}"
    );
    assert!(!warned.contains("job run"), "{warned}");
}
