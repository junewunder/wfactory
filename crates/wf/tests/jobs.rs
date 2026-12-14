#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
use serde_json::Value;

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wf"))
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

struct Factory {
    dir: tempfile::TempDir,
    started: Vec<String>,
}

impl Factory {
    fn new() -> Factory {
        Factory {
            dir: tempfile::tempdir().unwrap(),
            started: Vec::new(),
        }
    }

    fn state_dir(&self) -> &Path {
        self.dir.path()
    }

    fn run(&self, args: &[&str]) -> Output {
        wf(self.state_dir(), args)
    }

    fn start(&mut self, command: &[&str]) -> (String, String) {
        let mut args = vec!["--json", "job", "start", "--"];
        args.extend_from_slice(command);
        let output = self.run(&args);
        assert!(output.status.success(), "{output:?}");
        let started = json(&output);
        let id = started["id"].as_i64().unwrap().to_string();
        let name = started["name"].as_str().unwrap().to_owned();
        self.started.push(id.clone());
        (id, name)
    }

    fn wait(&self, id: &str) -> (Option<i32>, Value) {
        let output = self.run(&["--json", "job", "wait", id, "--timeout", "15s"]);
        (output.status.code(), json(&output))
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        for id in &self.started {
            self.run(&["job", "stop", id]);
            self.run(&["job", "wait", id, "--timeout", "15s"]);
        }
        self.run(&["job", "sweep"]);
    }
}

fn prefix_of(name: &str) -> String {
    let (prefix, _) = name.rsplit_once('-').unwrap();
    format!("{prefix}-")
}

fn services_left(prefix: &str) -> String {
    let listed = Command::new("systemctl")
        .args(["--user", "list-units", "--all", "--plain", "--no-legend"])
        .arg(format!("{prefix}*"))
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8(listed.stdout).unwrap()
}

#[test]
fn a_failing_job_runs_to_its_exit_code_with_output_transitions_and_log() {
    let mut factory = Factory::new();
    let (id, name) = factory.start(&["sh", "-c", "echo hi; exit 3"]);
    let (code, waited) = factory.wait(&id);
    assert_eq!(code, Some(1), "{waited}");
    assert_eq!(waited["job"]["state"], "exited");
    assert_eq!(waited["job"]["ending"]["how"], "exited");
    assert_eq!(waited["job"]["ending"]["code"], 3);

    let output: PathBuf = factory.state_dir().join("jobs").join(format!("{id}.out"));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "hi\n");

    let shown = json(&factory.run(&["--json", "job", "show", &id]));
    assert_eq!(shown["job"]["name"], name.as_str());
    assert_eq!(shown["job"]["spec"]["output"], output.display().to_string());
    let transitions = shown["transitions"].as_array().unwrap();
    let last = transitions.last().unwrap();
    assert_eq!(
        (&last["event"], &last["to"]),
        (&Value::from("exited"), &Value::from("exited"))
    );
    assert_eq!(last["note"], "exit code 3");

    let log = Connection::open(factory.state_dir().join("log.db")).unwrap();
    let logged: i64 = log
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'job' AND subject = ?1",
            [id.parse::<i64>().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(usize::try_from(logged).unwrap(), transitions.len());
    let (how, code, run_ms): (String, i64, i64) = log
        .query_row(
            "SELECT json_extract(fields, '$.how'), json_extract(fields, '$.code'),
                    json_extract(fields, '$.run_ms')
             FROM event WHERE name = 'job.ended'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((how.as_str(), code), ("exited", 3));
    assert!(run_ms >= 0, "run_ms {run_ms}");

    let by_job = json(&factory.run(&["--json", "log", "--job", &id]));
    let names: Vec<&str> = by_job
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.first(), Some(&"job.launched"));
    assert_eq!(names.last(), Some(&"job.ended"));
    assert!(services_left(&prefix_of(&name)).is_empty());
}

#[test]
fn a_stopped_job_ends_stopped_and_leaves_no_service() {
    let mut factory = Factory::new();
    let (id, name) = factory.start(&["sleep", "30"]);
    let stopped = factory.run(&["--json", "job", "stop", &id, "--note", "not needed"]);
    assert!(stopped.status.success(), "{stopped:?}");
    assert_eq!(json(&stopped)["state"], "stopping");
    let (code, waited) = factory.wait(&id);
    assert_eq!(code, Some(1), "{waited}");
    assert_eq!(waited["job"]["state"], "stopped");
    assert_eq!(waited["job"]["ending"]["how"], "stopped");
    let swept = factory.run(&["--json", "job", "sweep"]);
    assert_eq!(json(&swept), Value::Array(Vec::new()));
    assert_eq!(services_left(&prefix_of(&name)), "");
}

#[test]
fn a_job_that_needs_more_than_the_machine_has_is_refused_with_the_numbers_and_leaves_no_row() {
    let factory = Factory::new();
    let refused = factory.run(&[
        "job",
        "start",
        "--memory-needed",
        "999T",
        "--",
        "sleep",
        "30",
    ]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("no room: it needs 1022976.0 GiB free, and "),
        "{said}"
    );
    assert!(
        said.contains("less 3.0 GiB kept back for the rest of the machine"),
        "{said}"
    );
    let listed = json(&factory.run(&["--json", "job", "list"]));
    assert_eq!(listed, Value::Array(Vec::new()));
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(room["available"]["memory"], "known", "{room}");
    assert!(room["available"]["bytes"].as_u64().unwrap() > 0, "{room}");
    assert_eq!(room["reserve"], 3u64 << 30);
    let promised = room["promised"].as_array().unwrap();
    assert!(
        promised.iter().all(|promise| promise["ours"].is_null()),
        "only other stores' jobs run on this machine: {room}"
    );
    let held_back: u64 = promised
        .iter()
        .map(|promise| promise["held_back"].as_u64().unwrap())
        .sum();
    assert_eq!(room["held_for_others"], held_back);
    let human = String::from_utf8(factory.run(&["job", "room"]).stdout).unwrap();
    assert!(human.starts_with("available: "), "{human}");
    assert!(
        human.contains("kept back for the rest of the machine: 3.0 GiB\n"),
        "{human}"
    );
    assert!(human.contains("left to admit into: "), "{human}");
    assert!(human.contains("\ncores: "), "{human}");
    let waiting = room["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{room}");
    assert_eq!(waiting[0]["argv"], r#"["sleep", "30"]"#);
    assert_eq!(waiting[0]["refusals"], 1);
    assert!(
        waiting[0]["why"]
            .as_str()
            .unwrap()
            .starts_with("it needs 1022976.0 GiB free"),
        "{room}"
    );
    assert!(
        human.contains(
            "waiting: this store's commands refused in the last five minutes and not started since"
        ),
        "{human}"
    );
}

#[test]
fn a_command_that_starts_after_its_refusals_no_longer_waits() {
    let mut factory = Factory::new();
    let refused = factory.run(&[
        "job",
        "start",
        "--memory-needed",
        "999T",
        "--",
        "sleep",
        "30",
    ]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(room["waiting"].as_array().unwrap().len(), 1, "{room}");
    factory.start(&["sleep", "30"]);
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(room["waiting"], Value::Array(Vec::new()), "{room}");
    let human = String::from_utf8(factory.run(&["job", "room"]).stdout).unwrap();
    assert!(!human.contains("waiting"), "{human}");
}
