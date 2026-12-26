#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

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

    fn factory(&self, vars: &[(&str, &str)], args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut factory = command_in_world(env!("CARGO_BIN_EXE_own-runner"), self.dir.path());
        factory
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
            .env_remove("WF_EFFECT");
        factory
    }

    fn told_with(&self, vars: &[(&str, &str)], args: &[&str], line: Option<&Value>) -> Output {
        let mut factory = self
            .factory(vars, args)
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

struct Session {
    server: Child,
    says: Option<ChildStdin>,
    hears: BufReader<ChildStdout>,
}

impl Session {
    fn opened_in(world: &World) -> Session {
        let mut server = world
            .factory(&[], &["mcp"])
            .env("WF_TEST_ROOM_ONCE_THERE_IS", world.at("room"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Session {
            says: server.stdin.take(),
            hears: BufReader::new(server.stdout.take().unwrap()),
            server,
        }
    }

    fn calls(&mut self, tool: &str, arguments: &Value) -> String {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        });
        writeln!(self.says.as_mut().unwrap(), "{call}").unwrap();
        let mut line = String::new();
        self.hears.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn ends(mut self) {
        drop(self.says.take());
        self.server.wait().unwrap();
    }
}

fn waiting_in_job_room(world: &World) -> Vec<String> {
    let room = world.told(&["--json", "job", "room"], None);
    assert!(room.status.success(), "{room:?}");
    let shown: Value = serde_json::from_slice(&room.stdout).unwrap();
    let listed = shown["waiting"].as_array().unwrap();
    assert_eq!(shown["refused"], json!([]), "a wait is no refusal");
    listed
        .iter()
        .map(|waiting| {
            let argv: Vec<String> =
                serde_json::from_str(waiting["argv"].as_str().unwrap()).unwrap();
            argv.join(" ")
        })
        .collect()
}

#[test]
fn a_job_that_finds_no_room_is_shown_as_one_wait_and_starts_once_there_is_room() {
    let world = World::new();
    let mut session = Session::opened_in(&world);
    let heavy = json!({"name": "heavy"});
    let first = session.calls("start_job", &heavy);
    assert!(
        first.starts_with("the job heavy waits for room since "),
        "{first}"
    );
    let again = session.calls("start_job", &heavy);
    assert_eq!(first, again, "the same call answers with the wait there is");
    test_services::until("the wait to be logged", || {
        !waiting_in_job_room(&world).is_empty()
    });
    assert_eq!(
        waiting_in_job_room(&world),
        ["asked-while-there-was-no-room"]
    );
    assert!(world.starts().is_empty());

    std::fs::write(world.at("room"), "").unwrap();
    test_services::until("the job to start with no further call", || {
        !world.starts().is_empty()
    });
    let found = session.calls("job", &json!({"name": "heavy", "wait_seconds": 0}));
    assert!(found.contains("the job heavy (job 1)"), "{found}");
    session.ends();
    assert_eq!(world.starts(), ["asked-while-there-was-no-room"]);
    assert_eq!(world.systemd_calls(), "");
}

#[test]
fn a_wait_for_room_ends_with_its_session_and_starts_nothing() {
    let world = World::new();
    let mut session = Session::opened_in(&world);
    session.calls("start_job", &json!({"name": "heavy"}));
    session.ends();
    std::fs::write(world.at("room"), "").unwrap();
    test_services::until("the wait to be gone from job room", || {
        waiting_in_job_room(&world).is_empty()
    });
    assert!(world.starts().is_empty());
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
        slot_use: Default::default(),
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
