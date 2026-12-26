#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
    name: String,
    running: Vec<Child>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        for checkout in ["mine", "theirs"] {
            let made = Command::new("git")
                .args(["init", "-q", "-b", "main", checkout])
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(made.success());
        }
        let name = dir.path().file_name().unwrap().to_string_lossy();
        World {
            name: format!("server{}", name.replace('.', "")),
            dir,
            running: Vec::new(),
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn starts_in(&mut self, folder: &str) -> u32 {
        let mut child = command_in_world("sh", self.dir.path())
            .args(["-c", "echo; read -r _", &self.name])
            .current_dir(self.at(folder))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let started = child.stdout.as_mut().unwrap();
        started.read_exact(&mut [0]).unwrap();
        let id = child.id();
        self.running.push(child);
        id
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("mine"))
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_READY_GUARDS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("CLAUDE_PID", std::process::id().to_string())
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_HANDLERS")
            .env_remove("HOOK_START_LINES")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn machine_file_says(&self, text: &str) {
        let folder = self.at(".config/wf");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("machine.toml"), text).unwrap();
    }

    fn tells(&self, args: &[&str]) {
        let told = self.command(args).output().unwrap();
        assert!(told.status.success(), "{args:?}: {told:?}");
    }

    fn refusal(&self, command: &str) -> Option<String> {
        let command = command.replace("NAME", &self.name);
        let input = json!({
            "session_id": "0193b3c4-killing",
            "cwd": self.at("mine"),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        Some(
            said["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for child in &mut self.running {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_kill_is_refused_only_when_it_would_hit_the_session_itself_or_someone_elses_process() {
    let mut world = World::new();
    let shell = "the shell that will run this call";
    assert!(world.refusal("pkill -f NAME").unwrap().contains(shell));
    let mine = world.starts_in("mine");
    for passes in [
        "pkill -A -f NAME",
        "kill %1",
        "sleep 1 & kill $!",
        "echo pkill -f NAME",
        "ssh host pkill -A -f NAME",
    ] {
        assert_eq!(world.refusal(passes), None, "{passes}");
    }
    assert_eq!(world.refusal(&format!("kill {mine}")), None);

    let theirs = world.starts_in("theirs");
    let refused = world.refusal("pkill -f NAME").unwrap();
    assert!(refused.contains(shell), "{refused}");
    assert!(refused.contains(&format!("run: kill {mine}")), "{refused}");
    assert!(refused.contains(&format!("- {theirs} ")), "{refused}");
    let folder = world.at("theirs").display().to_string();
    assert!(refused.contains(&folder), "{refused}");

    let app = std::process::id();
    let refused = world.refusal(&format!("kill {app}")).unwrap();
    assert!(refused.contains("the agent app this session runs in"));
    assert!(world.refusal("ssh host pkill -f NAME").is_some());
}

#[test]
fn a_job_is_not_killed_by_a_session_when_the_machine_file_names_another_runner_or_cannot_be_read() {
    const SUPERVISOR: &str = "job_runner = \"supervisor\"\n";
    let world = World::new();
    world.machine_file_says(SUPERVISOR);
    let told = world.at("mine/process");
    let runs = "echo $$ > process.new; mv process.new process; exec sleep 60";
    world.tells(&["job", "start", "--", "sh", "-c", runs]);
    test_services::until("the job to name its process", || told.exists());
    let process = std::fs::read_to_string(&told).unwrap();
    let kill = format!("kill {}", process.trim());
    let refusals = [
        SUPERVISOR,
        "job_runner = \"systemd\"\n",
        "",
        "job_runner = ",
        "job_runner = \"launchd\"\n",
    ]
    .map(|says| {
        world.machine_file_says(says);
        (says, world.refusal(&kill))
    });
    world.machine_file_says(SUPERVISOR);
    world.tells(&["job", "stop", "1"]);
    world.tells(&["job", "observe", "1"]);
    for (says, refused) in refusals {
        let refused = refused.unwrap_or_else(|| panic!("{says:?} let the kill through"));
        assert!(refused.contains("part of wf's job"), "{says:?}: {refused}");
    }
}
