#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSIONS: u64 = 5;
const SESSIONS_BEGAN: i64 = 1_767_583_020;
const COMPILED_IN: &str = "find_session";
const LANDED: &str = "say";
const LANDED_AND_GONE_HERE: &str = "gone_here";
const ON_A_PRIVATE_BRANCH: &str = "vexley_tool";
const UNTRACKED: &str = "quillon_pay";
const OF_THE_FILE: &str = "lint";
const OF_THE_CHANGED_FILE: &str = "quillon_lint";
const JOB_OF_THE_FILE: &str = "sweep";
const JOB_OF_THE_CHANGED_FILE: &str = "quillon_sweep";
const GUARD_OF_THE_CODE: &str = "no-fold";
const GUARD_OF_THE_FILE: &str = "no-shred";
const GUARD_OF_THE_CHANGED_FILE: &str = "quillon-guard";

fn declared(tool: &str) -> String {
    format!("tools/session/{tool}.toml")
}

fn wf_toml(checks: &[&str], jobs: &[&str], guards: &[&str]) -> String {
    let runs = "command = \"true\"\ntime = \"1m\"\n";
    let checks = checks.iter().map(|name| format!("[check.{name}]\n{runs}"));
    let jobs = jobs.iter().map(|name| format!("[job.{name}]\n{runs}"));
    let guards = guards.iter().map(|name| {
        format!("[[guard]]\nname = \"{name}\"\ncommands = [\"shred\"]\nanswer = \"warn\"\nreason = \"It is gone.\"\ninstead = \"Fold it.\"\n")
    });
    format!(
        "format = 1\n{}",
        checks
            .chain(jobs)
            .chain(guards)
            .collect::<Vec<_>>()
            .concat()
    )
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [world.root(), world.state(), world.projects()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        world.git(&["init", "-q", "-b", "main"]);
        world.write(&declared(LANDED), "");
        world.write(&declared(LANDED_AND_GONE_HERE), "");
        world.write(
            "wf.toml",
            &wf_toml(&[OF_THE_FILE], &[JOB_OF_THE_FILE], &[GUARD_OF_THE_FILE]),
        );
        world.lands();
        world.git(&["switch", "-q", "-c", "quillon/leave-vexley"]);
        world.write(&declared(ON_A_PRIVATE_BRANCH), "");
        std::fs::remove_file(world.root().join(declared(LANDED_AND_GONE_HERE))).unwrap();
        world.lands();
        world.write(&declared(UNTRACKED), "");
        world.write(
            "wf.toml",
            &wf_toml(
                &[OF_THE_FILE, OF_THE_CHANGED_FILE],
                &[JOB_OF_THE_FILE, JOB_OF_THE_CHANGED_FILE],
                &[GUARD_OF_THE_FILE, GUARD_OF_THE_CHANGED_FILE],
            ),
        );
        let database = world.state().join(wf::DATABASE_FILE);
        drop(store::Store::open(&database, uuid::Uuid::from_u128(1)).unwrap());
        let log = wf::log_path(&world.state());
        drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
        let log = rusqlite::Connection::open(log).unwrap();
        for n in 0..SESSIONS {
            let session = format!("0a1b2c3d-0000-4000-8000-00000000000{n}");
            world.has_a_session(&session);
            for guard in [
                GUARD_OF_THE_CODE,
                GUARD_OF_THE_FILE,
                GUARD_OF_THE_CHANGED_FILE,
            ] {
                let fired = json!({"guard": guard, "answer": "warn", "session": session});
                log.execute(
                    "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 't', 'guard.fired', 'i', ?2)",
                    rusqlite::params![SESSIONS_BEGAN * 1_000_000, fired.to_string()],
                )
                .unwrap();
            }
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn state(&self) -> PathBuf {
        self.at("state")
    }

    fn projects(&self) -> PathBuf {
        self.at("claude")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.root().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn lands(&self) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", "land"]);
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn has_a_session(&self, session: &str) {
        let tools = [
            COMPILED_IN,
            LANDED,
            LANDED_AND_GONE_HERE,
            ON_A_PRIVATE_BRANCH,
            UNTRACKED,
        ]
        .map(|tool| (tool, json!({})));
        let checks = ["gate", OF_THE_FILE, OF_THE_CHANGED_FILE]
            .map(|check| ("run_check", json!({"check": check})));
        let jobs = [JOB_OF_THE_FILE, JOB_OF_THE_CHANGED_FILE]
            .map(|job| ("start_job", json!({"name": job})));
        let mut lines = vec![json!({"type": "user", "message": {"content": "go on"}})];
        for (at, (tool, input)) in tools.into_iter().chain(checks).chain(jobs).enumerate() {
            let id = format!("c{at}");
            lines.push(json!({"type": "assistant", "message": {
                "id": format!("r{at}"), "model": "claude-opus-5-6", "stop_reason": "tool_use",
                "content": [{
                    "type": "tool_use", "id": id, "name": format!("mcp__wf__{tool}"), "input": input
                }]
            }}));
            lines.push(json!({"type": "user", "message": {"content": [{
                "type": "tool_result", "tool_use_id": id, "is_error": false, "content": "done"
            }]}}));
        }
        let text: String = lines
            .into_iter()
            .enumerate()
            .map(|(at, mut line)| {
                line["uuid"] = json!(format!("line-{at}"));
                line["sessionId"] = json!(session);
                line["cwd"] = json!(self.root());
                line["entrypoint"] = json!("cli");
                line["timestamp"] = json!(format!("2026-01-05T03:17:{at:02}Z"));
                format!("{line}\n")
            })
            .collect();
        std::fs::write(self.projects().join(format!("{session}.jsonl")), text).unwrap();
    }

    fn exported(&self) -> (Value, String) {
        let to = self.at("figures.json");
        let output = self.factory(&to).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stdout).unwrap();
        (
            serde_json::from_slice(&std::fs::read(to).unwrap()).unwrap(),
            said,
        )
    }

    fn factory(&self, to: &Path) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path());
        command
            .args(["--json", "facts", "export", "--to"])
            .arg(to)
            .current_dir(self.root())
            .env("FACTS_READS_THE_CHECKOUT", "1")
            .env("WF_STATE_DIR", self.state())
            .env(lane::CONFIG_DIR_VAR, self.at("claude"))
            .env_remove(lane::CLAUDE_SESSION_VAR)
            .env_remove(lane::T3_THREAD_VAR)
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        command
    }
}

fn names<'f>(file: &'f Value, figure: &str) -> BTreeMap<&'f str, u64> {
    file["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["figure"] == figure)
        .map(|row| {
            (
                row["of"].as_str().unwrap(),
                row["sessions"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn left_out(said: &str) -> Value {
    let said: Value = serde_json::from_str(said).unwrap();
    said["exported"]["names_left_out"].clone()
}

#[test]
fn a_name_read_from_the_working_folder_leaves_only_when_the_default_branch_declares_it() {
    let world = World::new();
    let (file, said) = world.exported();
    for (figure, expected) in [
        (
            "tools_called",
            vec![
                COMPILED_IN,
                LANDED_AND_GONE_HERE,
                "run_check",
                LANDED,
                "start_job",
            ],
        ),
        ("checks_asked_for", vec!["gate", OF_THE_FILE]),
        ("jobs_asked_for", vec![JOB_OF_THE_FILE]),
        ("guards_fired", vec![GUARD_OF_THE_CODE, GUARD_OF_THE_FILE]),
    ] {
        let expected: BTreeMap<&str, u64> =
            expected.into_iter().map(|name| (name, SESSIONS)).collect();
        assert_eq!(names(&file, figure), expected, "{figure}");
    }
    for private in ["quillon", "vexley"] {
        assert!(!file.to_string().contains(private), "{private} in {file}");
        assert!(!said.contains(private), "{private} in {said}");
    }
    assert_eq!(
        left_out(&said),
        json!({"tools_called": 2, "checks_asked_for": 1, "jobs_asked_for": 1, "guards_fired": 1})
    );
}

#[test]
fn without_a_default_branch_only_what_is_compiled_in_is_named() {
    let world = World::new();
    world.git(&["branch", "-q", "-D", "main"]);
    let (file, _) = world.exported();
    let compiled = [
        (COMPILED_IN, SESSIONS),
        ("run_check", SESSIONS),
        ("start_job", SESSIONS),
    ];
    assert_eq!(names(&file, "tools_called"), compiled.into());
    assert_eq!(
        names(&file, "checks_asked_for"),
        [("gate", SESSIONS)].into()
    );
    assert_eq!(names(&file, "jobs_asked_for"), BTreeMap::new());
    assert_eq!(
        names(&file, "guards_fired"),
        [(GUARD_OF_THE_CODE, SESSIONS)].into()
    );
}
