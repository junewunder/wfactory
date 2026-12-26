#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use os::write_program;
use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world, until};

const NPM: &str = "#!/bin/sh\nexec sh \"scripts/${2#test:}.sh\"\n";
const PACKAGE: &str = r#"{"scripts": {
    "test:passes": "a", "test:fails": "a", "test:hangs": "a", "test:writes": "a", "test:reads": "a",
    "ship": "git push"
}}"#;
const SCRIPTS: [(&str, &str); 6] = [
    ("passes", "echo fine\n"),
    ("fails", "echo broken\nexit 3\n"),
    ("hangs", "exec sleep 600\n"),
    ("writes", "echo more >> tracked.txt\n"),
    ("reads", "cat loose.txt\n"),
    ("ship", "echo shipped\n"),
];
const TERMINATED: i32 = 128 + 15;

struct World {
    dir: tempfile::TempDir,
    repo: PathBuf,
    stand_in: Option<StandIn>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let world = World {
            dir,
            repo: top.join("repo"),
            stand_in: None,
        };
        std::fs::create_dir_all(world.repo.join("scripts")).unwrap();
        std::fs::create_dir(top.join("bin")).unwrap();
        write_program(top.join("bin/npm"), NPM).unwrap();
        world.write("package.json", PACKAGE);
        world.write("tracked.txt", "as committed\n");
        for (name, script) in SCRIPTS {
            world.write(&format!("scripts/{name}.sh"), script);
        }
        world.git(&["init", "-q"]);
        world.git(&["add", "."]);
        let who = [
            "-c",
            "user.name=Synthetic",
            "-c",
            "user.email=s@example.invalid",
        ];
        world.git(&[&who[..], &["commit", "-q", "-m", "Begin"]].concat());
        world.write("loose.txt", "in no commit\n");
        world
    }

    fn on_a_stand_in() -> World {
        let mut world = World::new();
        let stand_in = StandIn::install(world.dir.path().join("stand-in")).unwrap();
        world.stand_in = Some(stand_in);
        world
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.repo.join(name), text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let bin = self.repo.parent().unwrap().join("bin");
        let path = match &self.stand_in {
            Some(stand_in) => format!("{}:{path}", stand_in.dir().display()),
            None => path,
        };
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wf"), self.dir.path());
        command
            .args(args)
            .current_dir(&self.repo)
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("WF_STATE_DIR", self.state_dir())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(stand_in) = &self.stand_in {
            command.env(RUNTIME_DIR_ENV, stand_in.runtime_dir());
        }
        command
    }

    fn state_dir(&self) -> PathBuf {
        self.repo.join(".wf")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn tries(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["--json", "try-checks"], args].concat());
        assert!(output.status.success(), "{output:?}");
        read(&output)
    }

    fn jobs(&self) -> Vec<Value> {
        if !self.state_dir().join("state.db").exists() {
            return Vec::new();
        }
        match read(&self.run(&["--json", "job", "list"])) {
            Value::Array(jobs) => jobs,
            other => panic!("{other}"),
        }
    }

    fn hangs(&self) -> Child {
        let child = self
            .command(&["--json", "try-checks", "test:hangs"])
            .spawn()
            .unwrap();
        until("the hanging command to run", || {
            self.jobs()
                .iter()
                .any(|job| job["state"] == "running" && job["ended_at"].is_null())
        });
        assert_eq!(self.trees(), 1);
        child
    }

    fn trees(&self) -> usize {
        self.git(&["worktree", "list"]).lines().count() - 1
    }

    fn assert_nothing_is_left(&self) {
        assert_eq!(self.trees(), 0);
        let trials = self.state_dir().join("trials");
        let left: Vec<_> = std::fs::read_dir(&trials).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        for job in self.jobs() {
            assert!(!job["ended_at"].is_null(), "{job}");
        }
        assert_eq!(self.git(&["status", "--porcelain"]), "?? loose.txt\n");
        assert_eq!(
            std::fs::read_to_string(self.repo.join("tracked.txt")).unwrap(),
            "as committed\n"
        );
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let listed = self.run(&["--json", "job", "list"]);
        let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        for job in listed.iter().filter(|job| job["ended_at"].is_null()) {
            let id = job["id"].to_string();
            self.run(&["job", "stop", &id]);
            self.run(&["job", "wait", &id, "--timeout", "15s"]);
        }
        self.run(&["job", "sweep"]);
    }
}

fn read(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn signal(child: &Child, signal: &str) {
    let sent = Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

fn result_of<'v>(shown: &'v Value, name: &str) -> &'v Value {
    let command = format!("npm run {name}");
    shown["tried"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tried| tried["command"] == command.as_str())
        .unwrap_or_else(|| panic!("{name}: {shown}"))
}

#[test]
fn each_command_gets_its_own_result_from_the_commit_alone_and_only_the_good_one_is_declared() {
    let world = World::new();
    let shown = world.tries(&["--kind", "tests", "--time-limit", "8s"]);
    for (name, result) in [
        ("test:passes", "passed"),
        ("test:fails", "failed"),
        ("test:hangs", "past_its_limit"),
        ("test:writes", "changed_files"),
        ("test:reads", "failed"),
    ] {
        assert_eq!(result_of(&shown, name)["result"], result, "{name}: {shown}");
    }
    assert_eq!(shown["tried"].as_array().unwrap().len(), 5, "{shown}");
    assert_eq!(shown["commit"], world.git(&["rev-parse", "HEAD"]).trim());
    assert_eq!(
        result_of(&shown, "test:writes")["changed"],
        json!(["tracked.txt"])
    );
    let fails = result_of(&shown, "test:fails");
    assert_eq!(
        (&fails["why"], &fails["output_ends"]),
        (&json!("exit 3"), &json!("broken"))
    );
    let passes = result_of(&shown, "test:passes");
    assert!(passes["memory"].as_u64().is_some(), "{passes}");
    assert!(passes["ran_ms"].as_i64().is_some(), "{passes}");
    let declared = shown["declare"].as_str().unwrap();
    assert_eq!(declared.matches(".owner_check(").count(), 1, "{declared}");
    assert!(
        declared.contains(r#"command: ["npm", "run", "test:passes"]"#),
        "{declared}"
    );
    world.assert_nothing_is_left();
}

#[test]
fn what_is_not_a_check_runs_only_when_its_whole_command_is_given() {
    let world = World::on_a_stand_in();
    let refused = world.run(&["try-checks", "ship"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(said.contains("not a check, since it publishes"), "{said}");
    assert!(world.jobs().is_empty());
    let shown = world.tries(&["npm run ship"]);
    assert_eq!(result_of(&shown, "ship")["result"], "passed", "{shown}");
}

#[test]
fn an_interrupted_run_says_what_it_found_and_leaves_no_work_tree_and_no_job() {
    let world = World::on_a_stand_in();
    let hangs = world.hangs();
    signal(&hangs, "-TERM");
    let ended = hangs.wait_with_output().unwrap();
    assert_eq!(ended.status.code(), Some(TERMINATED), "{ended:?}");
    assert_eq!(read(&ended)["interrupted_by"], 15);
    world.assert_nothing_is_left();
}

#[test]
fn what_a_killed_run_left_is_stopped_and_removed_by_the_next() {
    let world = World::on_a_stand_in();
    let mut hangs = world.hangs();
    signal(&hangs, "-KILL");
    hangs.wait().unwrap();
    assert_eq!(world.trees(), 1);
    let shown = world.tries(&["npm run test:passes"]);
    assert_eq!(result_of(&shown, "test:passes")["result"], "passed");
    world.assert_nothing_is_left();
}
