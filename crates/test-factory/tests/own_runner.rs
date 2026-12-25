#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SYSTEMDS_PROGRAMS: [&str; 2] = ["systemctl", "systemd-run"];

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
        self.told_with_a_job_in(None, args, line)
    }

    fn told_with_a_job_in(
        &self,
        process: Option<u32>,
        args: &[&str],
        line: Option<&Value>,
    ) -> Output {
        let path = std::env::var("PATH").unwrap();
        let mut factory = command_in_world(env!("CARGO_BIN_EXE_own-runner"), self.dir.path())
            .args(args)
            .current_dir(self.at("repo"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_TEST_STARTS", self.at("starts"))
            .envs(process.map(|id| ("WF_TEST_PROCESS_OF_A_JOB", id.to_string())))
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
    let of_the_job = world.told_with_a_job_in(Some(process.id()), &hook, Some(&call));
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
