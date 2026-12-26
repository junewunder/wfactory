#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use os::Os;
use serde_json::{Value, json};
use test_services::command_in_world;

const SYSTEMDS_PROGRAMS: [&str; 2] = ["systemctl", "systemd-run"];

const SESSION: &str = "0193b3c4-builds";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.at("repo")).unwrap();
        for program in SYSTEMDS_PROGRAMS {
            os::write_program(
                world.at("bin").join(program),
                format!(
                    "#!/bin/sh\necho \"{program} $*\" >> '{}'\nexit 1\n",
                    world.at("systemd-calls").display()
                ),
            )
            .unwrap();
        }
        let made = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.at("repo"))
            .status()
            .unwrap();
        assert!(made.success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn told(&self, args: &[&str], line: Option<&Value>) -> Output {
        self.told_with(&[], args, line)
    }

    fn told_with(&self, vars: &[(&str, &str)], args: &[&str], line: Option<&Value>) -> Output {
        let path = std::env::var("PATH").unwrap();
        let mut factory = command_in_world(env!("CARGO_BIN_EXE_own-runner"), self.dir.path())
            .args(args)
            .current_dir(self.at("repo"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_TEST_STARTS", self.at("starts"))
            .env("CLAUDE_CODE_SESSION_ID", SESSION)
            .env_remove("T3CODE_THREAD_ID")
            .envs(vars.iter().copied())
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("HOME", self.dir.path())
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = factory.stdin.take().unwrap();
        if let Some(line) = line {
            writeln!(stdin, "{line}").unwrap();
        }
        let mut said = BufReader::new(factory.stdout.take().unwrap());
        let mut stdout = String::new();
        if line.is_some_and(|line| line.get("jsonrpc").is_some()) {
            said.read_line(&mut stdout).unwrap();
        }
        drop(stdin);
        said.read_to_string(&mut stdout).unwrap();
        let mut output = factory.wait_with_output().unwrap();
        output.stdout = stdout.into_bytes();
        output
    }

    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(self.at("starts"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| Some(line.split_once(' ')?.1.to_owned()))
            .collect()
    }

    fn systemd_calls(&self) -> String {
        std::fs::read_to_string(self.at("systemd-calls")).unwrap_or_default()
    }
}

#[test]
fn job_starts_and_reads_its_job_through_the_machines_one_job_runner() {
    let world = World::new();
    let started = world.told(&["--json", "job", "start", "--", "asked-by-job"], None);
    assert!(started.status.success(), "{started:?}");
    let room = world.told(&["--json", "job", "room"], None);
    assert!(room.status.success(), "{room:?}");
    assert_eq!(world.starts(), ["asked-by-job"], "{started:?}");
    assert_eq!(world.systemd_calls(), "");
}

#[test]
fn status_reads_a_job_through_the_job_runner_that_started_it() {
    let world = World::new();
    for args in [
        &["--json", "job", "start", "--", "asked-by-job"][..],
        &["--json", "job", "observe", "1"],
    ] {
        let told = world.told(args, None);
        assert!(told.status.success(), "{told:?}");
    }
    let status = world.told(&["--json", "status"], None);
    assert!(status.status.success(), "{status:?}");
    let shown: Value = serde_json::from_slice(&status.stdout).unwrap();
    let waiting = &shown["waits"]["folders"];
    assert_eq!(waiting.as_array().map(Vec::len), Some(1), "{waiting}");
    assert_eq!(waiting[0]["command"], json!(["asked-by-job"]));
    assert_eq!(world.systemd_calls(), "");
}

#[test]
fn the_tool_server_starts_a_job_through_the_machines_one_job_runner() {
    let world = World::new();
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "start_job", "arguments": {"name": "build"}},
    });
    let served = world.told(&["mcp"], Some(&call));
    assert!(served.status.success(), "{served:?}");
    assert_eq!(world.starts(), ["asked-by-the-tool-server"], "{served:?}");
    assert_eq!(world.systemd_calls(), "");
}

#[test]
fn the_hook_after_a_tool_call_says_once_that_a_job_the_session_started_has_ended() {
    let world = World::new();
    let start = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "start_job", "arguments": {"name": "build"}},
    });
    let served = world.told(&["mcp"], Some(&start));
    assert!(served.status.success(), "{served:?}");
    let call = json!({
        "session_id": SESSION,
        "cwd": world.at("repo"),
        "hook_event_name": "PostToolUse",
        "tool_name": "Read",
        "tool_input": {"file_path": world.at("repo").join("a.txt")},
        "tool_response": {"type": "text"},
    });
    let next_call = || {
        let ended = [("WF_TEST_JOBS_ENDED", "1")];
        world.told_with(&ended, &["hook", "claude-code"], Some(&call))
    };
    let told = next_call();
    assert!(!told.stdout.is_empty(), "{told:?}");
    let said: Value = serde_json::from_slice(&told.stdout).unwrap();
    let said = said["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        said.starts_with("A job this session started has ended: the job build (job 1) ")
            && said.lines().count() == 1,
        "{said}"
    );
    let again = next_call();
    assert!(
        again.status.success() && again.stdout.is_empty(),
        "{again:?}"
    );
}

#[test]
fn a_kill_of_a_jobs_process_is_refused_by_what_the_machines_one_job_runner_says() {
    let world = World::new();
    let started = world.told(&["--json", "job", "start", "--", "asked-by-job"], None);
    assert!(started.status.success(), "{started:?}");
    let mut process = command_in_world("sh", world.dir.path())
        .args(["-c", "read -r _"])
        .current_dir(world.at("repo"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let call = json!({
        "session_id": "0193b3c4-killing",
        "cwd": world.at("repo"),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": format!("kill {}", process.id())},
    });
    let hook = ["hook", "claude-code"];
    let of_a_job = [("WF_TEST_PROCESS_OF_A_JOB", &*process.id().to_string())];
    let of_the_job = world.told_with(&of_a_job, &hook, Some(&call));
    let of_no_job = world.told(&hook, Some(&call));
    process.kill().unwrap();
    process.wait().unwrap();

    assert!(!of_the_job.stdout.is_empty(), "{of_the_job:?}");
    let said: Value = serde_json::from_slice(&of_the_job.stdout).unwrap();
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny", "{said}");
    let refused = said["permissionDecisionReason"].as_str().unwrap();
    assert!(refused.contains("part of wf's job"), "{refused}");
    assert!(refused.contains("job stop 1"), "{refused}");
    assert!(of_no_job.stdout.is_empty(), "{of_no_job:?}");
    assert_eq!(world.systemd_calls(), "");
}

#[test]
fn a_factorys_own_program_supervises_a_job_on_a_machine_without_systemd() {
    let dir = tempfile::tempdir().unwrap();
    let os = os::Supervised::new()
        .by_the_program(env!("CARGO_BIN_EXE_own-runner"))
        .admitting_apart_in(dir.path());
    let spec = os::JobSpec {
        name: os::JobName::new("wf-1").unwrap(),
        command: ["sh", "-c", "echo ran; exit 3"].map(String::from).to_vec(),
        dir: dir.path().to_owned(),
        env: std::collections::BTreeMap::new(),
        output: dir.path().join("job.out"),
        memory_max: None,
        memory_needed: None,
        memory_earlier_peak: None,
        memory_earlier_curve: None,
        cpu_weight: None,
        launched_at: jiff::Timestamp::UNIX_EPOCH,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(5),
        time_limit: None,
        until_stopped: false,
        sandbox: None,
    };
    os.start(&spec).unwrap();
    test_services::until("the job to end", || {
        matches!(
            os.observe(&spec.name),
            os::Observed::Ended(os::End {
                how: os::How::Exited { code: 3 },
                ..
            })
        )
    });
    assert_eq!(std::fs::read_to_string(&spec.output).unwrap(), "ran\n");
    os.forget(&spec.name, None).unwrap();
}

#[test]
fn job_stop_ends_a_job_whose_supervisor_was_killed_and_which_was_listed_as_running() {
    let world = World::new();
    let told = |args: &[&str]| -> Value {
        let ended = command_in_world(env!("CARGO_BIN_EXE_own-runner"), world.dir.path())
            .arg("--json")
            .args(args)
            .current_dir(world.at("repo"))
            .env("WF_STATE_DIR", world.at("state"))
            .env("WF_TEST_SUPERVISES_ITS_JOBS", "1")
            .env("HOME", world.dir.path())
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .output()
            .unwrap();
        assert!(ended.status.success(), "{args:?}: {ended:?}");
        serde_json::from_slice(&ended.stdout).unwrap()
    };
    let started = told(&["job", "start", "--", "sleep", "300"]);
    let name = os::JobName::new(started["name"].as_str().unwrap()).unwrap();
    let os = os::Supervised::new().admitting_apart_in(world.dir.path());
    let os::Observed::Running { pid, .. } = os.observe(&name) else {
        panic!("{:?}", os.observe(&name));
    };
    let process = |pid| os::Processes::process(&os::Ps::default(), pid).unwrap();
    let runs = |pid| process(pid).is_some_and(|listed| !listed.ended);
    let supervisor = process(pid).unwrap().parent;
    let kill = ["-KILL", &supervisor.to_string()].map(String::from);
    assert!(Command::new("kill").args(kill).status().unwrap().success());
    test_services::until("the supervisor to be gone", || !runs(supervisor));

    assert_eq!(told(&["job", "observe", "1"])["state"], "running");
    assert!(runs(pid));
    told(&["job", "stop", "1"]);
    test_services::until("the job to be stopped", || {
        told(&["job", "observe", "1"])["state"] == "stopped"
    });
    assert!(!runs(pid));
}
