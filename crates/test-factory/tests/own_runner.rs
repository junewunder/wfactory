#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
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
        let path = std::env::var("PATH").unwrap();
        let mut factory = command_in_world(env!("CARGO_BIN_EXE_own-runner"), self.dir.path())
            .args(args)
            .current_dir(self.at("repo"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_TEST_STARTS", self.at("starts"))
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
        drop(stdin);
        factory.wait_with_output().unwrap()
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
