#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use os::Os;
use rusqlite::Connection;
use serde_json::Value;
use store::Store;
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};
use uuid::Uuid;

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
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
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open(&dir.path().join("state.db"), Uuid::now_v7()).unwrap());
        Factory {
            dir,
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
        let listed = self.run(&["--json", "job", "list"]);
        let listed: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        let unended = listed
            .iter()
            .filter(|job| job["ended_at"].is_null())
            .map(|job| job["id"].to_string());
        let ids: BTreeSet<String> = self.started.iter().cloned().chain(unended).collect();
        for id in &ids {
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
    if cfg!(not(target_os = "linux")) {
        return String::new();
    }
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
fn a_job_whose_command_holds_a_long_prompt_takes_one_line_of_the_list_and_is_shown_whole() {
    let mut factory = Factory::new();
    let prompt = "one line of a prompt\n".repeat(300);
    let (id, _) = factory.start(&["sh", "-c", "exit 0", &prompt]);
    assert_eq!(factory.wait(&id).0, Some(0));
    for asked in [
        &["job", "list"][..],
        &["job", "list", "--all"],
        &["job", "list", "--state", "exited"],
    ] {
        let listed = factory.run(asked);
        assert!(listed.status.success(), "{listed:?}");
        let said = String::from_utf8(listed.stdout).unwrap();
        assert_eq!(said.lines().count(), 2, "{asked:?}: {said}");
        assert!(said.contains("sh -c exit 0 one line of a prompt"), "{said}");
    }
    let shown = String::from_utf8(factory.run(&["job", "show", &id]).stdout).unwrap();
    assert!(shown.contains(&prompt), "{shown}");
}

#[test]
fn a_running_job_is_listed_and_shown_with_what_its_earlier_good_runs_took() {
    let mut factory = Factory::new();
    let exits_with = factory.state_dir().join("exits-with");
    let suite = format!(
        "read -r code < '{}' && exit \"$code\"; exec sleep 60",
        exits_with.display()
    );
    let suite = ["sh", "-c", &suite];
    for (code, waited) in [("0", 0), ("3", 1), ("0", 0)] {
        std::fs::write(&exits_with, format!("{code}\n")).unwrap();
        let (id, _) = factory.start(&suite);
        assert_eq!(factory.wait(&id).0, Some(waited));
    }
    std::fs::remove_file(&exits_with).unwrap();
    let (id, _) = factory.start(&suite);

    let shown = json(&factory.run(&["--json", "job", "show", &id]));
    let listed = json(&factory.run(&["--json", "job", "list"]));
    let newest = listed.as_array().unwrap().last().unwrap();
    for figures in [&shown["running"], &newest["running"]] {
        assert_eq!(figures["earlier_good_runs"]["count"], 2, "{figures}");
        assert!(
            figures["earlier_good_runs"]["longest"].is_string(),
            "{figures}"
        );
    }
    let said = |asked: &[&str]| String::from_utf8(factory.run(asked).stdout).unwrap();
    let shown = said(&["job", "show", &id]);
    assert!(
        shown.contains(" so far; its last 2 good runs took "),
        "{shown}"
    );
    let listed = said(&["job", "list"]);
    assert!(listed.contains("  2 took "), "{listed}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs the memory peak systemd keeps of a job however short"
)]
fn a_commands_earlier_runs_are_found_by_the_command_and_counted_as_the_next_start_counts_it() {
    let mut factory = Factory::new();
    let asks = |factory: &Factory, command: &[&str]| {
        let output = factory.run(&[&["--json", "job", "earlier", "--"], command].concat());
        assert!(output.status.success(), "{output:?}");
        json(&output)
    };
    let suite = ["sh", "-c", "exit 0", "suite"];
    let never = factory.run(&["job", "earlier", "--", "sh"]);
    assert_eq!(never.status.code(), Some(0));
    assert!(never.stdout.starts_with(b"never ran: "), "{never:?}");
    for _ in 0..3 {
        let (id, _) = factory.start(&suite);
        assert_eq!(factory.wait(&id).0, Some(0));
    }
    let (id, _) = factory.start(&["sh", "-c", "exit 0", "other"]);
    assert_eq!(factory.wait(&id).0, Some(0));

    let earlier = asks(&factory, &suite);
    assert_eq!(earlier["runs_in_all"], 3, "{earlier}");
    let mut run = run_in(&factory, factory.state_dir(), &suite);
    assert!(run.output().unwrap().status.success());
    let launched = logged(&factory, "job.launched").pop().unwrap();
    assert!(launched["memory_size"].is_u64(), "{launched}");
    assert_eq!(earlier["counted_at"]["size"], launched["memory_size"]);

    let begun = asks(&factory, &["sh", "-c"]);
    let commands = begun["commands_beginning_with_it"].as_array().unwrap();
    let runs: Vec<&Value> = commands.iter().map(|command| &command["runs"]).collect();
    assert_eq!(runs, [4, 1], "{begun}");
}

#[test]
fn a_run_killed_at_its_memory_cap_is_marked_among_its_commands_earlier_runs() {
    let mut factory = Factory::new();
    let eats = ["tail", "/dev/zero"];
    let start = ["--json", "job", "start", "--memory-max", "32M", "--"];
    let started = factory.run(&[&start[..], &eats].concat());
    assert!(started.status.success(), "{started:?}");
    let id = json(&started)["id"].to_string();
    factory.started.push(id.clone());
    let (_, waited) = factory.wait(&id);
    assert_eq!(waited["job"]["ending"]["how"], "out_of_memory", "{waited}");
    let earlier = factory.run(&["job", "earlier", "--", "tail", "/dev/zero"]);
    let earlier = String::from_utf8(earlier.stdout).unwrap();
    assert!(earlier.contains("  at least "), "{earlier}");
    assert!(earlier.contains("cap 32 MiB"), "{earlier}");
}

#[test]
fn a_wait_for_several_jobs_ends_with_the_first_that_ends_and_names_the_ones_still_running() {
    let mut factory = Factory::new();
    let (long, long_name) = factory.start(&["sleep", "60"]);
    let (short, _) = factory.start(&["sh", "-c", "sleep 1; echo built"]);
    let both = ["job", "wait", &long, &short, "--timeout", "30s"];

    let first = factory.run(&both);
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let said = String::from_utf8(first.stdout).unwrap();
    let output = factory
        .state_dir()
        .join("jobs")
        .join(format!("{short}.out"));
    assert!(
        said.contains(&format!("(job {short}) succeeded (exit 0), after "))
            && said.ends_with(&format!(
                "Its whole output is in {}. Its output ends:\nbuilt\n\nstill running: job {long} ({long_name})\n",
                output.display()
            )),
        "{said}"
    );

    let shown = json(&factory.run(&[&["--json"], &both[..]].concat()));
    let ids = |jobs: &Value| -> Vec<String> {
        jobs.as_array()
            .unwrap()
            .iter()
            .map(|job| job["id"].to_string())
            .collect()
    };
    assert_eq!(shown["ended"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["ended"][0]["job"]["id"].to_string(), short);
    assert_eq!(shown["ended"][0]["output_tail"], "built\n");
    assert_eq!(ids(&shown["still_running"]), [long.as_str()]);
    let running = json(&factory.run(&["--json", "job", "list", "--state", "running"]));
    assert_eq!(ids(&running), [long.as_str()]);
}

#[test]
fn a_wait_for_several_jobs_exits_as_the_one_that_ended_first_did_and_shows_every_ended_one() {
    let mut factory = Factory::new();
    let go = factory.state_dir().join("go");
    let once_told = format!(
        "go='{}'; {}; echo fine",
        go.display(),
        test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let the job end")
    );
    let (later, _) = factory.start(&["sh", "-c", &once_told]);
    let (earlier, _) = factory.start(&["sh", "-c", "echo broken; exit 3"]);
    assert_eq!(factory.wait(&earlier).0, Some(1));
    std::fs::write(&go, "").unwrap();
    assert_eq!(factory.wait(&later).0, Some(0));
    let waited = factory.run(&["job", "wait", &later, &earlier]);
    assert_eq!(waited.status.code(), Some(1), "{waited:?}");
    let said = String::from_utf8(waited.stdout).unwrap();
    let at = |text: String| said.find(&text).unwrap_or_else(|| panic!("{text}: {said}"));
    assert!(
        at(format!("(job {earlier}) failed (exit 3)")) < at(format!("(job {later}) succeeded")),
        "{said}"
    );
    assert!(said.ends_with("still running: none\n"), "{said}");
}

#[test]
fn a_wait_that_times_out_exits_2_and_leaves_every_job_running() {
    let mut factory = Factory::new();
    let (one, one_name) = factory.start(&["sleep", "60"]);
    let (two, two_name) = factory.start(&["sleep", "60"]);
    let several = factory.run(&["job", "wait", &one, &two, "--timeout", "1s"]);
    assert_eq!(several.status.code(), Some(2), "{several:?}");
    assert_eq!(
        String::from_utf8(several.stdout).unwrap(),
        format!(
            "no job ended within 1s\n\nstill running: job {one} ({one_name}), job {two} ({two_name})\n"
        )
    );
    for ids in [vec![&one], vec![&one, &one]] {
        let mut args = vec!["job", "wait", "--timeout", "1s"];
        args.extend(ids.into_iter().map(String::as_str));
        let single = factory.run(&args);
        assert_eq!(single.status.code(), Some(2), "{single:?}");
        assert_eq!(
            String::from_utf8(single.stdout).unwrap(),
            format!("job {one} ({one_name}) is still running after 1s\n")
        );
    }
    let running = json(&factory.run(&["--json", "job", "list", "--state", "running"]));
    assert_eq!(running.as_array().unwrap().len(), 2, "{running}");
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
    let again = factory.run(&["job", "stop", &id]);
    assert_eq!(again.status.code(), Some(1), "{again:?}");
    let said = String::from_utf8(again.stderr).unwrap();
    assert!(
        said.contains(&format!(
            "job {id} cannot be stopped: it already ended, stopped"
        )),
        "{said}"
    );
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
    assert_eq!(
        room["promised"],
        Value::Array(Vec::new()),
        "a test counts no job of the machine it runs on: {room}"
    );
    assert_eq!(room["held_for_others"], 0);
    let human = String::from_utf8(factory.run(&["job", "room"]).stdout).unwrap();
    assert!(
        human.starts_with(&format!(
            "this store's jobs are admitted apart from the machine's, as {} is {}: ",
            os::ADMISSION_DIR_ENV,
            factory.state_dir().canonicalize().unwrap().display()
        )),
        "{human}"
    );
    assert!(human.contains("\navailable: "), "{human}");
    assert!(
        human.contains("kept back for the rest of the machine: 3.0 GiB\n"),
        "{human}"
    );
    assert!(human.contains("left to admit into: "), "{human}");
    assert!(human.contains("\ncores: "), "{human}");
    assert_eq!(room["waiting"], Value::Array(Vec::new()), "{room}");
    let refused = room["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{room}");
    assert_eq!(refused[0]["argv"], r#"["sleep", "30"]"#);
    assert_eq!(
        refused[0]["dir"],
        std::env::current_dir().unwrap().display().to_string()
    );
    assert_eq!(refused[0]["refusals"], 1);
    assert!(
        refused[0]["why"]
            .as_str()
            .unwrap()
            .starts_with("it needs 1022976.0 GiB free"),
        "{room}"
    );
    assert!(
        human.contains("refused: this store's commands refused in the last five minutes and not started since, whose caller did not wait"),
        "{human}"
    );
    assert!(!human.contains("waiting: "), "{human}");
}

#[test]
fn a_refused_command_is_listed_until_it_starts_in_the_same_directory() {
    let mut factory = Factory::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let refuse_in = |factory: &Factory, dir: &Path| {
        let refused = factory.run(&[
            "job",
            "start",
            "--dir",
            dir.to_str().unwrap(),
            "--memory-needed",
            "999T",
            "--",
            "sleep",
            "30",
        ]);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    };
    let here = std::env::current_dir().unwrap();
    refuse_in(&factory, &here);
    refuse_in(&factory, elsewhere.path());
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(room["refused"].as_array().unwrap().len(), 2, "{room}");
    factory.start(&["sleep", "30"]);
    let room = json(&factory.run(&["--json", "job", "room"]));
    let refused = room["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{room}");
    assert_eq!(refused[0]["dir"], elsewhere.path().display().to_string());
}

fn logged(factory: &Factory, name: &str) -> Vec<Value> {
    let log = Connection::open(factory.state_dir().join("log.db")).unwrap();
    let mut statement = log
        .prepare("SELECT fields FROM event WHERE name = ?1 ORDER BY id")
        .unwrap();
    statement
        .query_map([name], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|fields| serde_json::from_str(&fields.unwrap()).unwrap())
        .collect()
}

fn job_commands_ran_for(factory: &Factory) -> Vec<Value> {
    let log = Connection::open(factory.state_dir().join("log.db")).unwrap();
    let mut statement = log
        .prepare("SELECT fields FROM span WHERE name = 'job_command' ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|fields| serde_json::from_str(&fields.unwrap()).unwrap())
        .collect()
}

fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    for _ in 0..300 {
        if let Some(seen) = look() {
            return seen;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("gave up waiting for {what}");
}

const TOO_MUCH: [&str; 2] = ["--memory-needed", "999T"];

#[test]
fn a_start_that_waits_past_its_wait_is_refused_as_without_it_and_logs_one_wait_never_a_refusal_per_ask()
 {
    let factory = Factory::new();
    let mut args = vec!["job", "start", "--wait", "2s", "--poll", "200ms"];
    args.extend(TOO_MUCH);
    args.extend(["--", "sleep", "30"]);
    let refused = factory.run(&args);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("error: no room: it needs 1022976.0 GiB free, and "),
        "{said}"
    );
    assert_eq!(
        said.matches("job.waits_for_room").count(),
        1,
        "it says why once: {said}"
    );
    assert!(refused.stdout.is_empty(), "{:?}", refused.stdout);
    assert!(logged(&factory, "job.refused").is_empty());
    let waits = logged(&factory, "job.waits_for_room");
    assert_eq!(waits.len(), 1, "{waits:?}");
    let left = logged(&factory, "job.left_without_room");
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["wait"], waits[0]["wait"]);
    assert_eq!(left[0]["why"], "no room within the 2s of --wait");
    assert!(left[0]["waited_ms"].as_i64().unwrap() >= 2000, "{left:?}");
    let listed = json(&factory.run(&["--json", "job", "list"]));
    assert_eq!(listed, Value::Array(Vec::new()));
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(room["waiting"], Value::Array(Vec::new()), "{room}");
    assert_eq!(room["refused"], Value::Array(Vec::new()), "{room}");
}

#[test]
fn a_start_that_waits_is_listed_while_it_waits_and_a_sigterm_ends_it_leaving_nothing_behind() {
    let factory = Factory::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let waiting_in = |dir: &Path| {
        command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), factory.state_dir())
            .args(["job", "start", "--wait", "5m", "--poll", "200ms", "--dir"])
            .arg(dir)
            .args(TOO_MUCH)
            .args(["--", "sleep", "30"])
            .env("WF_STATE_DIR", factory.state_dir())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let here = std::env::current_dir().unwrap();
    let mut one = waiting_in(&here);
    let other = waiting_in(elsewhere.path());
    let room = until("both waits to be listed", || {
        let room = json(&factory.run(&["--json", "job", "room"]));
        (room["waiting"].as_array().unwrap().len() == 2).then_some(room)
    });
    let waiting = room["waiting"].as_array().unwrap();
    let of = |pid: u32| {
        waiting
            .iter()
            .find(|seen| seen["pid"] == pid)
            .unwrap_or_else(|| panic!("no wait of pid {pid}: {room}"))
    };
    assert_eq!(of(one.id())["dir"], here.display().to_string());
    assert_eq!(
        of(other.id())["dir"],
        elsewhere.path().display().to_string()
    );
    assert_eq!(of(one.id())["argv"], r#"["sleep", "30"]"#);
    assert!(
        of(one.id())["why"]
            .as_str()
            .unwrap()
            .starts_with("it needs 1022976.0 GiB free"),
        "{room}"
    );
    assert_eq!(room["refused"], Value::Array(Vec::new()), "{room}");
    let human = String::from_utf8(factory.run(&["job", "room"]).stdout).unwrap();
    assert!(
        human.contains("waiting: this store's commands that wf is waiting to admit"),
        "{human}"
    );

    let killed = Command::new("kill")
        .args(["-TERM", &one.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let ended = one.wait().unwrap();
    assert_eq!(ended.code(), Some(128 + 15), "{ended:?}");
    let left = logged(&factory, "job.left_without_room");
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["why"], "interrupted by signal 15");
    let room = json(&factory.run(&["--json", "job", "room"]));
    let still: Vec<&Value> = room["waiting"]
        .as_array()
        .unwrap()
        .iter()
        .map(|seen| &seen["pid"])
        .collect();
    assert_eq!(still, [&Value::from(other.id())], "{room}");

    let other_pid = other.id();
    let killed = Command::new("kill")
        .args(["-KILL", &other_pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    other.wait_with_output().unwrap();
    let room = json(&factory.run(&["--json", "job", "room"]));
    assert_eq!(
        room["waiting"],
        Value::Array(Vec::new()),
        "a wait whose process was killed outright is gone with it: {room}"
    );
    assert_eq!(logged(&factory, "job.left_without_room").len(), 1);
    assert!(logged(&factory, "job.refused").is_empty());
    let listed = json(&factory.run(&["--json", "job", "list"]));
    assert_eq!(listed, Value::Array(Vec::new()));
}

#[test]
fn a_start_that_waits_for_a_full_slot_starts_when_the_slot_frees_and_logs_how_long_it_waited() {
    let mut factory = Factory::new();
    let config = tempfile::tempdir().unwrap();
    let slot = format!("wf-test-{}", std::process::id());
    std::fs::create_dir_all(config.path().join("wf")).unwrap();
    std::fs::write(
        config.path().join("wf").join("machine.toml"),
        format!("[slots]\n{slot} = 1\n"),
    )
    .unwrap();
    let state_dir = factory.state_dir().to_path_buf();
    let command = |args: &[&str]| {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), &state_dir);
        command
            .args(args)
            .env("WF_STATE_DIR", &state_dir)
            .env("XDG_CONFIG_HOME", config.path());
        command
    };
    let run = |args: &[&str]| command(args).output().unwrap();
    let lets_go = config.path().join("let-go");
    let until_let_go = format!(
        "go='{}'; {}",
        lets_go.display(),
        test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let go of the slot")
    );
    let first = run(&[
        "--json",
        "job",
        "start",
        "--slot",
        &slot,
        "--",
        "sh",
        "-c",
        &until_let_go,
    ]);
    assert!(first.status.success(), "{first:?}");
    factory
        .started
        .push(json(&first)["id"].as_i64().unwrap().to_string());
    let waiting = command(&[
        "--json", "job", "start", "--wait", "1m", "--poll", "200ms", "--slot", &slot, "--",
        "sleep", "30",
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    until("the second start to wait for the slot", || {
        (logged(&factory, "job.waits_for_room").len() == 1).then_some(())
    });
    std::fs::write(&lets_go, "").unwrap();
    let waited = waiting.wait_with_output().unwrap();
    assert!(waited.status.success(), "{waited:?}");
    let said = String::from_utf8(waited.stderr.clone()).unwrap();
    assert!(
        said.contains(&format!("the slot {slot} is full: 1 of 1 taken")),
        "{said}"
    );
    assert_eq!(said.matches("job.waits_for_room").count(), 1, "{said}");
    let started = json(&waited);
    let second = started["id"].as_i64().unwrap();
    factory.started.push(second.to_string());
    assert_eq!(started["state"], "launching");
    let found = logged(&factory, "job.found_room");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["id"], second);
    assert_eq!(found[0]["waited_for"], format!("the slot {slot}"));
    assert!(found[0]["waited_ms"].as_i64().unwrap() > 0, "{found:?}");
    assert_eq!(
        found[0]["wait"],
        logged(&factory, "job.waits_for_room")[0]["wait"]
    );
    assert!(logged(&factory, "job.refused").is_empty());
    assert!(logged(&factory, "job.left_without_room").is_empty());
    let room = json(&run(&["--json", "job", "room"]));
    assert_eq!(room["waiting"], Value::Array(Vec::new()), "{room}");
}

struct StandInMachine {
    runtime: tempfile::TempDir,
    config: tempfile::TempDir,
    slot: String,
}

impl StandInMachine {
    fn with_one_place() -> StandInMachine {
        let machine = StandInMachine {
            runtime: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
            slot: format!("wf-test-world-{}", std::process::id()),
        };
        for shared in ["bus", "systemd"] {
            std::os::unix::fs::symlink(
                os::runtime_dir().join(shared),
                machine.runtime.path().join(shared),
            )
            .unwrap();
        }
        std::fs::create_dir(machine.config.path().join("wf")).unwrap();
        std::fs::write(
            machine.config.path().join("wf/machine.toml"),
            format!("[slots]\n{} = 1\n", machine.slot),
        )
        .unwrap();
        machine
    }

    fn holds_its_admission_lock(&self) -> std::fs::File {
        let lock = self.runtime.path().join(os::ADMISSION_LOCK);
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let held = std::fs::File::create(lock).unwrap();
        held.lock().unwrap();
        held
    }

    fn command(&self, world: &Path, factory: &Factory, args: &[&str]) -> Command {
        let wf = Path::new(env!("CARGO_BIN_EXE_wf-without-guides"));
        let mut command = self.program(wf, world, factory);
        command.args(args);
        command
    }

    fn program(&self, program: &Path, world: &Path, factory: &Factory) -> Command {
        let mut command = support::apart_from_a_surrounding_factory(program, world);
        command
            .current_dir(factory.state_dir())
            .env("WF_STATE_DIR", factory.state_dir())
            .env("XDG_RUNTIME_DIR", self.runtime.path())
            .env("XDG_CONFIG_HOME", self.config.path());
        command
    }

    fn real_command(&self, factory: &Factory, args: &[&str]) -> Command {
        let mut command = self.command(factory.state_dir(), factory, args);
        command.env_remove(os::ADMISSION_DIR_ENV);
        command
    }

    fn takes_the_place(&self, factory: &mut Factory, mut start: Command) -> (String, String) {
        let started = start
            .args(["--slot", &self.slot, "--", "sleep", "60"])
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
        let started = json(&started);
        let id = started["id"].as_i64().unwrap().to_string();
        factory.started.push(id.clone());
        (id, started["name"].as_str().unwrap().to_owned())
    }
}

const START: [&str; 3] = ["--json", "job", "start"];

#[test]
fn a_tests_job_starts_while_another_process_holds_the_machines_admission_lock() {
    let machine = StandInMachine::with_one_place();
    let _held = machine.holds_its_admission_lock();
    let mut factory = Factory::new();
    let start = machine.command(factory.state_dir(), &factory, &START);
    machine.takes_the_place(&mut factory, start);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "sets a machine apart by its XDG_RUNTIME_DIR"
)]
fn real_jobs_come_and_go_unseen_by_a_test_whose_own_jobs_wait_for_each_other() {
    let machine = StandInMachine::with_one_place();
    let world = tempfile::tempdir().unwrap();
    let [mut real, mut first, mut second] = [Factory::new(), Factory::new(), Factory::new()];
    let start = machine.real_command(&real, &START);
    let (real_id, real_name) = machine.takes_the_place(&mut real, start);
    let start = machine.command(world.path(), &first, &START);
    let (first_id, first_name) = machine.takes_the_place(&mut first, start);

    let waiting = machine
        .command(world.path(), &second, &START)
        .args(["--wait", "1m", "--poll", "200ms", "--slot", &machine.slot])
        .args(["--", "sleep", "60"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let room = |mut command: Command| json(&command.output().unwrap());
    let seen = || room(machine.command(world.path(), &second, &["--json", "job", "room"]));
    let taken_by = |name: &str, in_line: u32| serde_json::json!([{"name": machine.slot, "capacity": 1, "held_by": [name], "in_line": in_line}]);
    let before = until("the second start to wait for the first", || {
        Some(seen()).filter(|room| room["waiting"].as_array().unwrap().len() == 1)
    });
    assert_eq!(before["slots"], taken_by(&first_name, 1), "{before}");
    let real_room = room(machine.real_command(&real, &["--json", "job", "room"]));
    let own_slot = |room: &Value| -> Vec<Value> {
        let slots = room["slots"].as_array().unwrap().iter();
        slots
            .filter(|slot| slot["name"] == machine.slot.as_str())
            .cloned()
            .collect()
    };
    assert_eq!(
        Value::Array(own_slot(&real_room)),
        taken_by(&real_name, 0),
        "{real_room}"
    );
    assert!(real_room.get("admits_apart_in").is_none(), "{real_room}");

    let stopped = machine
        .real_command(&real, &["job", "stop", &real_id])
        .output()
        .unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    real.wait(&real_id);
    let start = machine.real_command(&real, &START);
    machine.takes_the_place(&mut real, start);
    let after = seen();
    assert_eq!(after["slots"], before["slots"], "{after}");
    assert_eq!(after["waiting"][0]["why"], before["waiting"][0]["why"]);

    first.run(&["job", "stop", &first_id]);
    let waited = waiting.wait_with_output().unwrap();
    assert!(waited.status.success(), "{waited:?}");
    second
        .started
        .push(json(&waited)["id"].as_i64().unwrap().to_string());
    assert_eq!(logged(&second, "job.waits_for_room").len(), 1);
}

#[test]
fn a_job_in_a_slots_line_is_listed_as_waiting_before_the_log_says_that_it_waits() {
    let machine = StandInMachine::with_one_place();
    let world = tempfile::tempdir().unwrap();
    let mut factory = Factory::new();
    let start = machine.command(world.path(), &factory, &START);
    machine.takes_the_place(&mut factory, start);
    let mut waiting = machine
        .command(world.path(), &factory, &START)
        .args(["--wait", "1m", "--slot", &machine.slot])
        .args(["--", "sleep", "60"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until("the second start to say that it waits", || {
        (logged(&factory, "job.waits_for_room").len() == 1).then_some(())
    });
    let mut log = Connection::open(factory.state_dir().join("log.db")).unwrap();
    log.busy_handler(Some(os::retry_while_busy)).unwrap();
    let unsaid = log.execute("DELETE FROM event WHERE name = 'job.waits_for_room'", []);
    assert_eq!(unsaid.unwrap(), 1);

    let room = machine
        .command(world.path(), &factory, &["--json", "job", "room"])
        .output()
        .unwrap();
    waiting.kill().unwrap();
    waiting.wait().unwrap();
    let room = json(&room);
    assert_eq!(room["slots"][0]["in_line"], 1, "{room}");
    let listed = room["waiting"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{room}");
    assert_eq!(listed[0]["argv"], r#"["sleep", "60"]"#);
    assert_eq!(
        listed[0]["in_line"],
        serde_json::json!([{"slot": machine.slot, "place": 1, "of": 1}])
    );
}

#[test]
fn a_job_that_waits_for_a_slot_starts_once_another_factory_raises_the_slots_limit() {
    let machine = StandInMachine::with_one_place();
    let world = tempfile::tempdir().unwrap();
    let [mut first, mut second] = [Factory::new(), Factory::new()];
    let start = machine.command(world.path(), &first, &START);
    let (first_id, _) = machine.takes_the_place(&mut first, start);
    let waiting = machine
        .command(world.path(), &second, &START)
        .args(["--wait", "1m", "--poll", "200ms", "--slot", &machine.slot])
        .args(["--", "sleep", "60"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    until("the second start to wait for the first", || {
        let room = machine
            .command(world.path(), &second, &["--json", "job", "room"])
            .output()
            .unwrap();
        (json(&room)["waiting"].as_array()?.len() == 1).then_some(())
    });
    let limit = format!("slots.{}", machine.slot);
    let set = |capacity: &str| {
        let set = machine
            .command(
                world.path(),
                &first,
                &["machine", "set", &limit, capacity, "--note", "two fit"],
            )
            .output()
            .unwrap();
        assert!(set.status.success(), "{set:?}");
    };
    set("2");
    let waited = waiting.wait_with_output().unwrap();
    assert!(waited.status.success(), "{waited:?}");
    second
        .started
        .push(json(&waited)["id"].as_i64().unwrap().to_string());

    set("1");
    let shown = machine
        .command(world.path(), &second, &["--json", "machine", "show"])
        .output()
        .unwrap();
    let shown = json(&shown);
    assert_eq!(
        (&shown["limits"][0]["value"], &shown["limits"][0]["in_use"]),
        (&Value::from(1), &Value::from(2)),
        "a lower limit stops no job: {shown}"
    );
    let first_job = json(&first.run(&["--json", "job", "show", &first_id]));
    assert!(first_job["job"]["ended_at"].is_null(), "{first_job}");
}

#[test]
fn a_job_told_of_a_folder_that_is_none_is_refused_instead_of_counted_nowhere() {
    let machine = StandInMachine::with_one_place();
    let factory = Factory::new();
    let refused = machine
        .command(Path::new("a/world"), &factory, &["job", "start"])
        .args(["--slot", &machine.slot, "--", "sleep", "60"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("WF_ADMISSION_DIR is \"a/world\", which is not an absolute path"),
        "{said}"
    );
}

#[test]
fn poll_is_refused_without_wait_past_a_minute_and_under_a_tenth_of_a_second() {
    let factory = Factory::new();
    let alone = factory.run(&["job", "start", "--poll", "1s", "--", "true"]);
    assert_eq!(alone.status.code(), Some(2), "{alone:?}");
    let slow = factory.run(&["job", "start", "--wait", "1h", "--poll", "2m", "--", "true"]);
    assert_eq!(slow.status.code(), Some(2), "{slow:?}");
    let said = String::from_utf8(slow.stderr).unwrap();
    assert!(
        said.contains(
            "is more than 1m: a wait that asks less often is lost from job room between its beats"
        ),
        "{said}"
    );
    let fast = factory.run(&[
        "job", "start", "--wait", "1h", "--poll", "1ms", "--", "true",
    ]);
    assert_eq!(fast.status.code(), Some(2), "{fast:?}");
    let said = String::from_utf8(fast.stderr).unwrap();
    assert!(
        said.contains("is less than 100ms: every ask reads each running job from the job runner"),
        "{said}"
    );
    let listed = json(&factory.run(&["--json", "job", "list"]));
    assert_eq!(listed, Value::Array(Vec::new()));
}

#[test]
fn a_start_that_waits_under_nohup_outlives_a_hangup_and_is_still_ended_by_a_sigterm() {
    let factory = Factory::new();
    let mut waiting = waiting_for_memory(&factory, true);
    waiting.signal("HUP");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(waiting.child.try_wait().unwrap(), None, "a hangup ended it");
    assert_eq!(waiting_count(&factory), 1);
    assert!(logged(&factory, "job.left_without_room").is_empty());
    waiting.signal("TERM");
    assert_eq!(waiting.ends().0, Some(128 + 15));
    assert_eq!(waiting_count(&factory), 0);
    let left = logged(&factory, "job.left_without_room");
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["why"], "interrupted by signal 15");
}

fn start_counting_shells(factory: &Factory, nohup: bool) -> Command {
    let dir = factory.state_dir();
    os::write_program(
        dir.join("sh"),
        "#!/bin/sh\necho called >> \"$0.calls\"\nexec /bin/sh \"$@\"\n",
    )
    .unwrap();
    let wf = env!("CARGO_BIN_EXE_wf-without-guides");
    let mut command = command_in_world(if nohup { "nohup" } else { wf }, dir);
    if nohup {
        command.arg(wf);
    }
    let path = std::env::var("PATH").unwrap();
    command
        .args(START)
        .env("PATH", format!("{}:{path}", dir.display()))
        .env("WF_STATE_DIR", dir)
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn waiting_count(factory: &Factory) -> usize {
    json(&factory.run(&["--json", "job", "room"]))["waiting"]
        .as_array()
        .unwrap()
        .len()
}

fn waiting_for_memory(factory: &Factory, nohup: bool) -> Shell {
    let dir = factory.state_dir();
    std::fs::write(
        dir.join(os::MEMINFO_IN_ITS_FOLDER),
        "MemTotal: 1073741824 kB\nMemAvailable: 0 kB\n",
    )
    .unwrap();
    let waiting = Shell::typing(start_counting_shells(factory, nohup).args([
        "--wait",
        "30s",
        "--poll",
        "200ms",
        "--memory-needed",
        "1G",
        "--",
        "true",
    ]));
    until("job start to wait for memory", || {
        (waiting_count(factory) == 1).then_some(())
    });
    waiting
}

fn waiting_without_proc(factory: &Factory, nohup: bool) -> Shell {
    let dir = factory.state_dir();
    std::fs::create_dir(dir.join("proc")).unwrap();
    let waiting = waiting_for_memory(factory, nohup);
    assert_eq!(
        std::fs::read_to_string(dir.join("sh.calls")).unwrap(),
        "called\n"
    );
    waiting
}

#[test]
fn without_proc_a_wait_under_nohup_survives_a_hangup_and_starts_when_room_returns() {
    let factory = Factory::new();
    let waiting = waiting_without_proc(&factory, true);
    waiting.signal("HUP");
    let dir = factory.state_dir();
    std::fs::write(
        dir.join("more-memory"),
        "MemTotal: 1073741824 kB\nMemAvailable: 1073741824 kB\n",
    )
    .unwrap();
    std::fs::rename(dir.join("more-memory"), dir.join(os::MEMINFO_IN_ITS_FOLDER)).unwrap();
    let (code, said) = waiting.ends();
    assert_eq!(
        code,
        Some(0),
        "keep waiting under nohup after SIGHUP: {said}"
    );
    let started: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(factory.wait(&started["id"].to_string()).0, Some(0));
    assert_eq!(logged(&factory, "job.found_room").len(), 1);
    assert!(logged(&factory, "job.left_without_room").is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.join("sh.calls")).unwrap(),
        "called\n"
    );
}

#[test]
fn without_proc_a_hangup_ends_an_ordinary_wait_and_sigterm_ends_either_wait() {
    for (nohup, signal, number) in [(false, "HUP", 1), (false, "TERM", 15), (true, "TERM", 15)] {
        let factory = Factory::new();
        let waiting = waiting_without_proc(&factory, nohup);
        waiting.signal(signal);
        assert_eq!(
            waiting.ends(),
            (Some(128 + number), String::new()),
            "watch {signal} with nohup={nohup}"
        );
        let left = logged(&factory, "job.left_without_room");
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left[0]["why"], format!("interrupted by signal {number}"));
        assert_eq!(
            json(&factory.run(&["--json", "job", "list"])),
            serde_json::json!([])
        );
    }
}

#[test]
fn only_a_wait_without_process_status_asks_a_shell() {
    let factory = Factory::new();
    let dir = factory.state_dir();
    std::fs::create_dir_all(dir.join("proc/self")).unwrap();
    let mut start = start_counting_shells(&factory, false);
    let refused = start.args(TOO_MUCH).args(["--", "true"]).output().unwrap();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        !dir.join("sh.calls").exists(),
        "skip the shell without --wait"
    );

    std::fs::write(dir.join("proc/self/status"), "SigIgn:\t0000000000000000\n").unwrap();
    let waiting = waiting_for_memory(&factory, false);
    waiting.signal("TERM");
    assert_eq!(waiting.ends().0, Some(143));
    assert!(
        !dir.join("sh.calls").exists(),
        "read SigIgn without a shell"
    );
}

fn check_script(dir: &Path, says: &str) {
    let scripts = dir.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = scripts.join("check.sh");
    os::write_program(&script, format!("#!/bin/sh\necho \"{says} $*\"\n")).unwrap();
}

#[test]
fn a_command_named_by_a_relative_path_runs_the_work_trees_copy_not_the_launch_directorys() {
    let mut factory = Factory::new();
    let launch = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    check_script(launch.path(), "launch directory's copy");
    check_script(tree.path(), "work tree's copy");
    for (command, said) in [
        (
            vec!["scripts/check.sh", "cargo", "build"],
            "work tree's copy cargo build\n",
        ),
        (
            vec!["sh", "-c", "scripts/check.sh --all"],
            "work tree's copy --all\n",
        ),
    ] {
        let started =
            command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), factory.state_dir())
                .args(["--json", "job", "start", "--dir"])
                .arg(tree.path())
                .arg("--")
                .args(&command)
                .env("WF_STATE_DIR", factory.state_dir())
                .current_dir(launch.path())
                .output()
                .unwrap();
        assert!(started.status.success(), "{started:?}");
        let id = json(&started)["id"].as_i64().unwrap().to_string();
        factory.started.push(id.clone());
        let (code, waited) = factory.wait(&id);
        assert_eq!(code, Some(0), "{command:?}: {waited}");
        let output = factory.state_dir().join("jobs").join(format!("{id}.out"));
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            said,
            "{command:?}"
        );
    }
}

fn run_in(factory: &Factory, dir: &Path, command: &[&str]) -> Command {
    let kib = 1u64 << 30;
    std::fs::write(
        factory.state_dir().join(os::MEMINFO_IN_ITS_FOLDER),
        format!("MemTotal: {kib} kB\nMemAvailable: {kib} kB\n"),
    )
    .unwrap();
    let mut run = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), factory.state_dir());
    run.args(["job", "run", "--"])
        .args(command)
        .current_dir(dir)
        .env("WF_STATE_DIR", factory.state_dir());
    run
}

struct Shell {
    child: Child,
    lines: Receiver<String>,
}

impl Shell {
    const PATIENCE: Duration = Duration::from_mins(2);

    fn typing(command: &mut Command) -> Shell {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let (tells, lines) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if tells.send(line).is_err() {
                    return;
                }
            }
        });
        Shell { child, lines }
    }

    fn next_line(&self) -> String {
        self.lines
            .recv_timeout(Shell::PATIENCE)
            .expect("job run said nothing more")
    }

    fn signal(&self, signal: &str) {
        let sent = Command::new("kill")
            .args([&format!("-{signal}"), &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    fn ends(mut self) -> (Option<i32>, String) {
        let mut said = String::new();
        loop {
            match self.lines.recv_timeout(Shell::PATIENCE) {
                Ok(line) => {
                    said.push_str(&line);
                    said.push('\n');
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("job run did not end: {said}"),
            }
        }
        let ended = until("job run to end", || self.child.try_wait().unwrap());
        (ended.code(), said)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs the memory peak systemd keeps of a job however short"
)]
fn a_run_exits_with_its_commands_own_code_and_the_next_is_admitted_by_its_peak() {
    let factory = Factory::new();
    let run = || {
        let command = ["sh", "-c", "echo broken; exit 7"];
        Shell::typing(&mut run_in(&factory, factory.state_dir(), &command)).ends()
    };
    let (code, said) = run();
    assert_eq!(code, Some(7), "{said}");
    let output = factory.state_dir().join("jobs/1.out");
    assert!(said.starts_with("started job 1 ("), "{said}");
    assert!(
        said.contains(&format!("\noutput: {}\n", output.display())),
        "{said}"
    );
    assert!(
        said.contains("(job 1) failed (exit 7), after ")
            && said.ends_with(" Its output ends:\nbroken\n"),
        "{said}"
    );
    assert_eq!(run().0, Some(7));
    let launched = logged(&factory, "job.launched");
    let basis = |at: usize| launched[at]["memory_basis"].as_str().unwrap();
    assert!(basis(0).starts_with("no earlier run"), "{launched:?}");
    assert!(
        basis(1).starts_with("earlier runs of its command peaked at"),
        "{launched:?}"
    );
}

#[test]
fn a_run_with_no_room_says_why_once_on_stderr_without_a_flag_while_it_waits() {
    let factory = Factory::new();
    let mut run = run_in(&factory, factory.state_dir(), &["true"]);
    std::fs::write(
        factory.state_dir().join(os::MEMINFO_IN_ITS_FOLDER),
        format!("MemTotal: {} kB\nMemAvailable: 0 kB\n", 1u64 << 30),
    )
    .unwrap();
    let mut waiting = Shell::typing(run.stderr(Stdio::piped()));
    let mut stderr = std::io::BufReader::new(waiting.child.stderr.take().unwrap());
    let (tells, first) = channel();
    let reads = std::thread::spawn(move || {
        let mut said = String::new();
        stderr.read_line(&mut said).unwrap();
        tells.send(said.clone()).unwrap();
        stderr.read_to_string(&mut said).unwrap();
        said
    });
    let why = first
        .recv_timeout(Shell::PATIENCE)
        .expect("job run waits and does not say why");
    assert!(
        why.contains("job.waits_for_room") && why.contains("it needs 4.0 GiB free, and "),
        "{why}"
    );
    waiting.signal("TERM");
    let (code, answered) = waiting.ends();
    assert_eq!((code, answered.as_str()), (Some(128 + 15), ""));
    let said = reads.join().unwrap();
    assert_eq!(said, why, "it says why once and nothing else");
    assert_eq!(logged(&factory, "job.waits_for_room").len(), 1);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads how systemd names a program it could not run"
)]
fn a_run_of_a_program_that_never_ran_exits_127_or_126_and_ends_by_saying_why() {
    let factory = Factory::new();
    let script = factory.state_dir().join("script");
    os::write_program(&script, "#!/no/such/interpreter\n").unwrap();
    for (program, code, why) in [
        ("./gone", 127, "found no program ./gone"),
        ("./script", 126, "never ran ./script: the file is there"),
    ] {
        let mut run = run_in(&factory, factory.state_dir(), &[program]);
        let (exit, said) = Shell::typing(&mut run).ends();
        assert_eq!(exit, Some(code), "{said}");
        let last = said.lines().last().unwrap();
        assert!(
            last.starts_with(&format!("exit {code}: ")) && last.contains(why),
            "{said}"
        );
    }
}

#[test]
fn a_run_that_cannot_be_recorded_exits_126_never_with_a_code_of_the_command() {
    let factory = Factory::new();
    std::fs::write(factory.state_dir().join("jobs"), "in the way").unwrap();
    let refused = run_in(&factory, factory.state_dir(), &["true"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(126), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(said.contains("cannot create"), "{said}");
}

#[test]
fn a_run_outlives_its_killed_shell_and_is_joined_there_and_started_anew_elsewhere() {
    let factory = Factory::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let go = factory.state_dir().join("go");
    let once_told = format!(
        "for _ in $(seq 3000); do [ -e '{}' ] && exit 7; sleep 0.1; done; exit 1",
        go.display()
    );
    let typing_in =
        |dir: &Path| Shell::typing(&mut run_in(&factory, dir, &["sh", "-c", &once_told]));
    let listed = || json(&factory.run(&["--json", "job", "list"]));
    let joined = "joined the same command, already running here as job 1 (";
    for (signal, expected, code) in [
        ("KILL", "started job 1 (", None),
        ("TERM", joined, Some(128 + 15)),
    ] {
        let waiting = typing_in(factory.state_dir());
        let began = waiting.next_line();
        assert!(began.starts_with(expected), "{signal}: {began}");
        waiting.signal(signal);
        let (ended, said) = waiting.ends();
        assert_eq!(ended, code, "{signal}: {said}");
        assert_eq!(listed().as_array().unwrap().len(), 1);
    }
    let here = typing_in(factory.state_dir());
    let began = here.next_line();
    assert!(began.starts_with(joined), "{began}");
    let there = typing_in(elsewhere.path());
    let began = there.next_line();
    assert!(began.starts_with("started job 2 ("), "{began}");
    assert_eq!(
        listed()[1]["spec"]["dir"],
        elsewhere
            .path()
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    );
    std::fs::write(&go, "").unwrap();
    for (waiting, job) in [(here, 1), (there, 2)] {
        let (code, said) = waiting.ends();
        assert_eq!(code, Some(7), "{said}");
        assert!(
            said.contains(&format!("(job {job}) failed (exit 7)")),
            "{said}"
        );
    }
    assert_eq!(listed().as_array().unwrap().len(), 2);
}

#[test]
fn the_wf_program_supervises_a_job_on_a_machine_without_systemd() {
    let dir = tempfile::tempdir().unwrap();
    let os = os::Supervised::new()
        .by_the_program(env!("CARGO_BIN_EXE_wf-without-guides"))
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
        keeps_awake: false,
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

#[expect(
    clippy::disallowed_methods,
    reason = "a test of a real job runner stamps its jobs with the real time"
)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

#[test]
fn a_command_run_without_systemd_is_next_admitted_by_the_peak_its_supervisor_read() {
    const MIB: u64 = 1 << 20;
    let dir = tempfile::tempdir().unwrap();
    let os = os::Supervised::new()
        .by_the_program(env!("CARGO_BIN_EXE_wf-without-guides"))
        .admitting_apart_in(dir.path());
    let available = |bytes: u64| {
        let kib = bytes / 1024;
        let meminfo = format!("MemTotal: {kib} kB\nMemAvailable: {kib} kB\n");
        std::fs::write(dir.path().join(os::MEMINFO_IN_ITS_FOLDER), meminfo).unwrap();
    };
    let holds_60_mib = concat!(
        "dd if=/dev/zero bs=62914560 count=1 2>/dev/null | { ",
        test_services::wait_in_sh!(until "[ -e go ]", "the word to end"),
        "; }"
    );
    let mut request = jobs::Request {
        merge_check: false,
        sandbox: None,
        command: ["sh", "-c", holds_60_mib].map(String::from).to_vec(),
        dir: dir.path().to_owned(),
        env: std::collections::BTreeMap::new(),
        output_dir: dir.path().to_owned(),
        memory_max: Some(200 * MIB),
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(2),
        time_limit: None,
        tag: None,
    };
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::now_v7()).unwrap();
    let mut jobs = jobs::Jobs::new(&mut store, &os).with_policy(jobs::Policy {
        memory_reserve: 0,
        ..jobs::Policy::default()
    });
    let first = jobs.launch(&request, "test", now()).unwrap();
    test_services::until("the job to hold what it asks for", || {
        os.memory_held(&first.name).known() >= Some(60 * MIB)
    });
    std::fs::write(dir.path().join("go"), "").unwrap();
    test_services::until("the job to end", || {
        matches!(os.observe(&first.name), os::Observed::Ended(_))
    });
    let ending = jobs.observe(first.id, now()).unwrap().ending.unwrap();
    assert_eq!(ending.ended, jobs::Ended::Exited { code: 0 });
    let peak = ending.memory_peak.unwrap();
    assert!((60 * MIB..90 * MIB).contains(&peak), "{peak}");
    assert_eq!(ending.memory_held_peak, Some(peak));

    request.memory_needed = Some(MIB);
    available(30 * MIB);
    let refused = jobs.launch(&request, "test", now()).unwrap_err();
    let jobs::Error::NoRoom(no_room) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(no_room.expected.unwrap().size, peak);
    request.command.push(String::from("never-ran"));
    let let_in = jobs.launch(&request, "test", now()).unwrap();
    os.forget(&let_in.name, None).unwrap();
}

struct Holder {
    process: Child,
    machine: StandInMachine,
    world: tempfile::TempDir,
}

impl Holder {
    fn of_a_slot_of_one() -> Holder {
        Holder {
            process: Command::new("sleep").arg("60").spawn().unwrap(),
            machine: StandInMachine::with_one_place(),
            world: tempfile::tempdir().unwrap(),
        }
    }

    fn command(&self, factory: &Factory, args: &[&str]) -> Command {
        self.machine.command(self.world.path(), factory, args)
    }

    fn says(&self, factory: &Factory, args: &[&str]) -> Output {
        self.command(factory, args).output().unwrap()
    }

    fn hold(&self, factory: &Factory, slot: &str, more: &[&str]) -> Command {
        self.hold_for(self.process.id(), factory, slot, more)
    }

    fn hold_for(&self, holder: u32, factory: &Factory, slot: &str, more: &[&str]) -> Command {
        let mut hold = self.command(factory, &["--json", "job", "hold", slot]);
        hold.args(["--why", "taps through the login page", "--process"])
            .arg(holder.to_string())
            .args(more);
        hold
    }

    fn holds(&self, factory: &Factory, more: &[&str]) -> String {
        let held = self
            .hold(factory, &self.machine.slot, more)
            .output()
            .unwrap();
        assert!(held.status.success(), "{held:?}");
        json(&held)["id"].to_string()
    }

    fn is_waited_for_by(&self, factory: &Factory) {
        until("a command to wait for the slot", || {
            let room = json(&self.says(factory, &["--json", "job", "room"]));
            (room["waiting"].as_array()?.len() == 1).then_some(())
        });
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
fn a_held_slot_keeps_out_another_factorys_job_until_the_release_and_never_the_holders_own() {
    let holder = Holder::of_a_slot_of_one();
    let slot = holder.machine.slot.as_str();
    let [first, mut second] = [Factory::new(), Factory::new()];
    let hold = holder.holds(&first, &[]);
    let waiting = holder
        .command(&second, &START)
        .args(["--wait", "1m", "--poll", "200ms", "--slot", slot])
        .args(["--", "sleep", "60"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    holder.is_waited_for_by(&second);

    let start = ["job", "start", "--slot", slot];
    let alone = holder.says(&first, &[&start[..], &["--", "true"]].concat());
    assert_eq!(alone.status.code(), Some(1), "{alone:?}");
    let inside = holder.says(
        &first,
        &[&start[..], &["--inside", &hold, "--", "true"]].concat(),
    );
    assert!(inside.status.success(), "{inside:?}");

    let room = String::from_utf8(holder.says(&second, &["job", "room"]).stdout).unwrap();
    let who = format!(
        "for process {} (sleep): taps through the login page",
        holder.process.id()
    );
    assert!(
        room.contains(&who) && room.contains("held since "),
        "{room}"
    );
    let refused = holder.hold(&second, slot, &[]).output().unwrap();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(said.contains(&who), "{said}");

    let released = holder.says(&first, &["job", "release", &hold]);
    assert!(released.status.success(), "{released:?}");
    let waited = waiting.wait_with_output().unwrap();
    assert!(waited.status.success(), "{waited:?}");
    second.started.push(json(&waited)["id"].to_string());
    let late = holder.says(&first, &["job", "start", "--inside", &hold, "--", "true"]);
    let said = String::from_utf8(late.stderr).unwrap();
    assert!(said.contains(&format!("the hold {hold} is over")), "{said}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "follows the holder of a slot through /proc"
)]
fn a_hold_ends_with_its_holder_and_at_its_limit_and_the_next_one_waits_for_that() {
    let mut holder = Holder::of_a_slot_of_one();
    let [first, second] = [Factory::new(), Factory::new()];
    let hold = holder.holds(&first, &[]);
    let own = std::process::id();
    let next = holder
        .hold_for(
            own,
            &second,
            &holder.machine.slot,
            &["--wait", "1m", "--poll", "200ms", "--for", "1s"],
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    holder.is_waited_for_by(&second);
    holder.process.kill().unwrap();
    holder.process.wait().unwrap();
    let (code, ended) = first.wait(&hold);
    assert_eq!(code, Some(0), "{ended}");
    assert_eq!(ended["job"]["state"], "exited", "{ended}");

    let held = next.wait_with_output().unwrap();
    assert!(held.status.success(), "{held:?}");
    let (_, ended) = second.wait(&json(&held)["id"].to_string());
    assert_eq!(ended["job"]["ending"]["how"], "stopped", "{ended}");
}

#[test]
fn a_slot_without_a_limit_cannot_be_held_and_the_refusal_names_the_line_to_add() {
    let holder = Holder::of_a_slot_of_one();
    let factory = Factory::new();
    let refused = holder.hold(&factory, "phone", &[]).output().unwrap();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    let file = holder.machine.config.path().join("wf/machine.toml");
    let line = format!("`phone = 1` under [slots] in {}", file.display());
    assert!(said.contains(&line), "{said}");
    let listed = json(&factory.run(&["--json", "job", "list"]));
    assert_eq!(listed, serde_json::json!([]));
}

const RUNS_AN_APP: &str = r#"
case "${0##*/}" in claude) export CLAUDE_PID=$$ ;; esac
app=$1
shift
"$app" -c "$1" "$app" "$@"
exit
"#;

const HOLDS_AND_RELEASES: &str = r#"
case "${0##*/}" in claude) export CLAUDE_PID=$$ ;; esac
wf=$2 slot=$3 said=$4
echo $$ >"$said/app"
"$wf" job release 2>"$said/without_a_hold" && exit 90
"$wf" --json job hold "$slot" --why 'a test' >"$said/held" || exit 91
"$wf" job release >"$said/released" || exit 92
exit 0
"#;

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the agent app that runs a shell"
)]
fn a_release_without_an_id_ends_the_one_hold_of_the_agent_app_that_runs_the_shell() {
    let machine = StandInMachine::with_one_place();
    let factory = Factory::new();
    let programs = tempfile::Builder::new()
        .prefix("agent apps ")
        .tempdir()
        .unwrap();
    let services = StandIn::install(programs.path().join("services")).unwrap();
    let path = std::env::var("PATH").unwrap();
    let path = format!(
        "{}:{}:{path}",
        programs.path().display(),
        services.dir().display()
    );
    let wf = Path::new(env!("CARGO_BIN_EXE_wf-without-guides"));
    let runs = |program: &Path| {
        let mut command = machine.program(program, factory.state_dir(), &factory);
        command
            .env("PATH", &path)
            .env(RUNTIME_DIR_ENV, services.runtime_dir())
            .env_remove("CLAUDE_PID");
        command
    };
    let answers = |args: &[&str]| json(&runs(wf).arg("--json").args(args).output().unwrap());
    for name in ["ordinary", "claude", "codex"] {
        std::os::unix::fs::symlink("/bin/sh", programs.path().join(name)).unwrap();
    }
    let slot_left_free =
        serde_json::json!([{"name": machine.slot, "capacity": 1, "held_by": [], "in_line": 0}]);
    for (surroundings, app) in [
        ("ordinary", "claude"),
        ("ordinary", "codex"),
        ("codex", "claude"),
        ("claude", "codex"),
    ] {
        let case = format!("{app} started by {surroundings}");
        let said = tempfile::tempdir().unwrap();
        let read = |name: &str| std::fs::read_to_string(said.path().join(name)).unwrap();
        let ran = runs(&programs.path().join(surroundings))
            .args(["-c", RUNS_AN_APP, surroundings, app])
            .arg(HOLDS_AND_RELEASES)
            .arg(wf)
            .arg(&machine.slot)
            .arg(said.path())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{case}: {ran:?}");
        let refused = read("without_a_hold");
        assert!(
            refused.contains("this session holds no slot"),
            "{case}: {refused}"
        );

        let held: Value = serde_json::from_str(&read("held")).unwrap();
        let holder = &held["held_for"];
        assert_eq!(
            holder["pid"].to_string(),
            read("app").trim(),
            "{case}: {held}"
        );
        assert_eq!(holder["program"], app, "{case}: {held}");

        let shown = answers(&["job", "show", &held["id"].to_string()]);
        assert_eq!(shown["job"]["state"], "stopped", "{case}: {shown}");
        let room = answers(&["job", "room"]);
        assert_eq!(room["slots"], slot_left_free, "{case}: {room}");
    }
    assert_eq!(services.started().len(), 4, "each hold is a service");
    let ran_for = job_commands_ran_for(&factory);
    assert!(!ran_for.is_empty());
    for tagged in ["unit", "session", "thread"] {
        assert!(
            ran_for.iter().all(|ran_for| ran_for[tagged].is_null()),
            "the {tagged} of the session that runs this test was passed on: {ran_for:?}"
        );
    }
}

const TOKEN: (&str, &str) = ("WF_TEST_TOKEN", "a-made-up-value");
const EMPTY: (&str, &str) = ("WF_TEST_EMPTY", "");
const SAYS_ITS_VARIABLES: &str =
    r#"echo "${WF_TEST_TOKEN-not set}|${WF_TEST_EMPTY-not set}|${WF_TEST_SET-not set}""#;

struct SeenByTheManager {
    path: String,
    calls: PathBuf,
}

fn starts_through_a_recorder(dir: &Path) -> SeenByTheManager {
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("systemd-run"))
        .find(|program| program.is_file())
        .unwrap();
    let calls = dir.join("calls");
    os::write_program(
        dir.join("bin/systemd-run"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nexec '{}' \"$@\"\n",
            calls.display(),
            real.display()
        ),
    )
    .unwrap();
    SeenByTheManager {
        path: format!("{}:{path}", dir.join("bin").display()),
        calls,
    }
}

fn started_in_a_shell_with_a_token(factory: &Factory, path: &str, args: &[&str]) -> Output {
    let asked = [&["--json", "job", "start"], args].concat();
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), factory.state_dir())
        .args(asked)
        .env("WF_STATE_DIR", factory.state_dir())
        .env("PATH", path)
        .envs([TOKEN, EMPTY])
        .env_remove("WF_TEST_SET")
        .output()
        .unwrap()
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts a job under systemd")]
fn a_passed_variable_reaches_the_job_and_only_its_name_is_in_the_log_the_store_and_the_command_line()
 {
    let mut factory = Factory::new();
    let recorder = tempfile::tempdir().unwrap();
    let seen = starts_through_a_recorder(recorder.path());
    let says = ["--", "sh", "-c", SAYS_ITS_VARIABLES];
    let passes = [
        "--pass",
        TOKEN.0,
        "--pass",
        EMPTY.0,
        "--env",
        "WF_TEST_SET=x",
    ];
    for (options, said) in [
        (&passes[..], "a-made-up-value||x\n"),
        (&[], "not set|not set|not set\n"),
    ] {
        let args = [options, &says].concat();
        let started = started_in_a_shell_with_a_token(&factory, &seen.path, &args);
        assert!(started.status.success(), "{started:?}");
        let id = json(&started)["id"].to_string();
        factory.started.push(id.clone());
        assert_eq!(factory.wait(&id).0, Some(0));
        let output = factory.state_dir().join("jobs").join(format!("{id}.out"));
        assert_eq!(std::fs::read_to_string(output).unwrap(), said);
    }
    let id = factory.started[0].clone();
    let calls = std::fs::read_to_string(&seen.calls).unwrap();
    assert!(calls.contains("\nWF_TEST_TOKEN\n"), "{calls}");
    let shown = String::from_utf8(factory.run(&["job", "show", &id]).stdout).unwrap();
    let in_json = json(&factory.run(&["--json", "job", "show", &id])).to_string();
    let launched = logged(&factory, "job.launched").remove(0).to_string();
    for names_it in [&calls, &shown, &in_json, &launched] {
        assert!(names_it.contains(TOKEN.0), "{names_it}");
        assert!(!names_it.contains(TOKEN.1), "{names_it}");
    }
    let mut looked_at = 0;
    for file in std::fs::read_dir(factory.state_dir()).unwrap() {
        let file = file.unwrap().path();
        if file.is_file() {
            looked_at += 1;
            let bytes = std::fs::read(&file).unwrap();
            let holds = |text: &str| bytes.windows(text.len()).any(|at| at == text.as_bytes());
            assert!(!holds(TOKEN.1), "{} holds the value", file.display());
        }
    }
    assert!(looked_at >= 2, "the store and the log are files there");
}

#[test]
fn a_start_that_passes_a_missing_variable_or_one_given_twice_is_refused_by_name_and_starts_nothing()
{
    let factory = Factory::new();
    let path = std::env::var("PATH").unwrap();
    let assigned = format!("{}=x", TOKEN.0);
    for (options, says) in [
        (
            &["--pass", TOKEN.0, "--pass", "WF_TEST_SET"][..],
            r#"the job ["deploy-it"] is not started: --pass names WF_TEST_SET, which is not set"#,
        ),
        (
            &["--pass", TOKEN.0, "--env", &assigned],
            "--env and --pass both name WF_TEST_TOKEN, so it is unclear",
        ),
        (&["--pass", &assigned], "the name of a variable alone"),
    ] {
        let args = [options, &["--", "deploy-it"]].concat();
        let refused = started_in_a_shell_with_a_token(&factory, &path, &args);
        assert!(!refused.status.success(), "{refused:?}");
        let why = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert!(why.contains(says), "{why}");
        assert!(!why.contains(TOKEN.1), "{why}");
    }
    assert_eq!(
        json(&factory.run(&["--json", "job", "list"])),
        Value::Array(Vec::new())
    );
}
