#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
    state_dir: PathBuf,
    interval_secs: i64,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "seed",
            ],
            &["remote", "add", "origin", "."],
        ] {
            let ran = Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(ran.status.success(), "git {args:?}: {ran:?}");
        }
        let state_dir = root.join(".wf");
        Checkout {
            dir,
            root,
            state_dir,
            interval_secs: 3600,
        }
    }

    fn holding_traced() -> Checkout {
        let checkout = Checkout::new();
        std::fs::create_dir_all(&checkout.state_dir).unwrap();
        std::fs::write(checkout.state_dir.join("hold-traced"), "").unwrap();
        checkout
    }

    fn release_traced(&self) {
        std::fs::remove_file(self.state_dir.join("hold-traced")).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .args(args)
            .current_dir(&self.root)
            .env("WF_STATE_DIR", &self.state_dir)
            .env("TZ", "UTC0")
            .env("HOOK_INTERVAL_SECS", self.interval_secs.to_string())
            .env_remove("HOOK_CLASH")
            .env_remove("HOOK_NO_ABOUT")
            .env_remove("HOOK_SLEEP_MS");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut with_json = vec!["--json"];
        with_json.extend_from_slice(args);
        let output = self.run(&with_json);
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn listed(&self, name: &str) -> Value {
        self.json(&["schedule", "list"])
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["function"] == name)
            .unwrap()
            .clone()
    }

    fn trace(&self) -> Vec<String> {
        std::fs::read_to_string(self.state_dir.join("traced.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn lane(&self, name: &str, sleep_ms: u64) -> Child {
        self.command(&["lane", "--name", name, "--until-empty"])
            .env("HOOK_SLEEP_MS", sleep_ms.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..1200 {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn text(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_command_that_clashes_with_a_built_in_is_refused_at_start_naming_both() {
    let checkout = Checkout::new();
    let refused = checkout
        .command(&["tracker", "list"])
        .env("HOOK_CLASH", "1")
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let (_, stderr) = text(&refused);
    assert!(
        stderr.contains("\"land\"") && stderr.contains("\"lander\""),
        "{stderr}"
    );
}

#[test]
fn a_command_whose_subcommand_has_no_about_is_refused_at_start_by_its_path() {
    let checkout = Checkout::new();
    let refused = checkout
        .command(&["tracker", "list"])
        .env("HOOK_NO_ABOUT", "1")
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let (_, stderr) = text(&refused);
    assert!(stderr.contains("\"tally open\" has no about"), "{stderr}");
}

#[test]
fn a_factorys_own_command_runs_beside_the_built_ins_with_the_tracker_in_hand() {
    let checkout = Checkout::new();
    for (title, kind) in [("a", "unit"), ("b", "unit"), ("c", "waits")] {
        let added = checkout.run(&["tracker", "add", title, "--kind", kind]);
        assert!(added.status.success(), "{added:?}");
    }
    let counted = checkout.json(&["count", "--kind", "unit"]);
    assert_eq!(counted["count"], 2, "{counted}");
    let (stdout, _) = text(&checkout.run(&["count", "--kind", "waits"]));
    assert_eq!(stdout.trim(), "1 units of kind waits");
    let (help, _) = text(&checkout.run(&["--help"]));
    assert!(
        help.contains("count") && help.contains("schedule"),
        "{help}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_failing_function_leaves_its_error_in_the_list_and_the_lane_goes_on_to_its_unit() {
    let checkout = Checkout::new();
    let added = checkout.run(&["tracker", "add", "a unit"]);
    assert!(added.status.success(), "{added:?}");
    let lane = checkout
        .command(&["lane", "--name", "a", "--until-empty"])
        .output()
        .unwrap();
    let (stdout, stderr) = text(&lane);
    assert!(lane.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains(&format!(
            "scheduled function fails failed (run 1): {}",
            hook_missing()
        )),
        "{stdout}"
    );
    assert!(stdout.contains("unit 1 at attempt 1"), "{stdout}");
    let listed = checkout.listed("fails");
    assert_eq!(listed["last"]["error"], hook_missing(), "{listed}");
    assert_eq!(listed["last"]["holder"], "a", "{listed}");
    let (human, _) = text(&checkout.run(&["schedule", "list"]));
    assert!(
        human.contains("failed: the planner's data is missing"),
        "{human}"
    );
    let by_hand = checkout.run(&["schedule", "run", "fails"]);
    assert!(!by_hand.status.success(), "{by_hand:?}");
    let (_, warned) = text(&by_hand);
    assert!(
        warned.contains("WARN") && warned.contains("schedule.failed"),
        "a warning shows without a flag: {warned}"
    );
    assert_eq!(checkout.listed("fails")["last"]["run"], 2);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_free_lane_asks_every_due_function_and_resumes_a_finished_wait_before_it_takes_a_new_unit() {
    let checkout = Checkout::new();
    let once = || {
        let lane = checkout.run(&["lane", "--name", "a", "--once"]);
        let (stdout, stderr) = text(&lane);
        assert!(lane.status.success(), "{stdout}{stderr}");
        stdout
    };
    let added = checkout.run(&["tracker", "add", "foo@2.0", "--kind", "waits"]);
    assert!(added.status.success(), "{added:?}");
    let first = once();
    assert_eq!(
        checkout.json(&["tracker", "show", "1"])["unit"]["state"],
        "waiting",
        "{first}"
    );
    let added = checkout.run(&["tracker", "add", "a new unit"]);
    assert!(added.status.success(), "{added:?}");
    let db = rusqlite::Connection::open(checkout.state_dir.join("state.db")).unwrap();
    let hour_ms = 3_600_000;
    assert_eq!(
        db.execute(
            "UPDATE schedule SET started_at = started_at - ?1, ended_at = ended_at - ?1",
            [hour_ms],
        )
        .unwrap(),
        3
    );
    let second = once();
    let lines: Vec<&str> = second.lines().collect();
    let [failed, probed, traced, worked] = lines.as_slice() else {
        panic!("each due function runs once, then one unit is worked: {second}");
    };
    assert_eq!(
        *failed,
        format!(
            "scheduled function fails failed (run 2): {}",
            hook_missing()
        )
    );
    assert_eq!(*probed, "scheduled function probes ran (run 2)");
    assert_eq!(*traced, "scheduled function traced ran (run 2)");
    assert!(worked.starts_with("unit 1 at attempt 1"), "{second}");
    let state = |unit: &str| checkout.json(&["tracker", "show", unit])["unit"]["state"].clone();
    assert_eq!((state("1"), state("2")), ("done".into(), "queued".into()));
}

fn hook_missing() -> &'static str {
    "the planner's data is missing"
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn lanes_started_together_never_run_one_function_at_once() {
    let checkout = Checkout::holding_traced();
    let mut lanes = ["a", "b", "c"].map(|name| checkout.lane(name, 0));
    let mut finished = 0;
    let ready = wait_for(|| {
        finished = lanes
            .iter_mut()
            .filter_map(|lane| lane.try_wait().unwrap())
            .count();
        let lines = checkout.trace().len();
        finished == 3 || lines > 1 || (finished == 2 && lines == 1)
    });
    let held = checkout.trace();
    checkout.release_traced();
    let outputs = lanes.map(|lane| lane.wait_with_output().unwrap());
    let trace = checkout.trace();
    let listed = checkout.listed("traced");
    let details = format!("held {held:?}, trace {trace:?}, schedule {listed}, lanes {outputs:#?}");
    assert!(
        outputs.iter().all(|output| output.status.success()),
        "{details}"
    );
    assert!(
        ready && finished == 2,
        "two lanes must finish while one holds traced: {details}"
    );
    let [start] = held.as_slice() else {
        panic!("only one lane may start traced while it is held: {details}");
    };
    let Some(pid) = start.strip_prefix("start ") else {
        panic!("expected traced to start: {details}");
    };
    assert_eq!(trace, [start.clone(), format!("end {pid}")], "{details}");
    assert_eq!(listed["last"]["run"], 1, "{details}");
    assert_eq!(listed["last"]["ended_run"], 1, "{details}");
    assert!(listed["last"]["error"].is_null(), "{details}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_function_whose_lane_died_mid_run_is_taken_again_after_its_interval() {
    let checkout = Checkout::holding_traced();
    let mut died = checkout.lane("a", 0);
    assert!(
        wait_for(|| !checkout.trace().is_empty()),
        "the first run must start"
    );
    died.kill().unwrap();
    died.wait().unwrap();
    let first = checkout.trace();
    let orphan = first[0].strip_prefix("start ").unwrap();
    assert!(
        wait_for(|| !PathBuf::from("/proc").join(orphan).exists()),
        "the run must stop once its lane is gone"
    );
    checkout.release_traced();
    assert!(
        !checkout.trace().iter().any(|line| line.starts_with("end")),
        "{:?}",
        checkout.trace()
    );
    let stopped = checkout.listed("traced");
    assert_eq!(
        (&stopped["last"]["ended_run"], &stopped["last"]["error"]),
        (
            &Value::from(1),
            &Value::from("the lane that took it is gone")
        ),
        "{stopped}"
    );
    let db = rusqlite::Connection::open(checkout.state_dir.join("state.db")).unwrap();
    let interval_ms = checkout.interval_secs * 1000;
    assert_eq!(
        db.execute(
            "UPDATE schedule SET started_at = started_at - ?1
             WHERE name = 'traced' AND ended_run = 1",
            [interval_ms],
        )
        .unwrap(),
        1
    );
    let early = checkout.run(&["lane", "--name", "b", "--until-empty"]);
    assert!(early.status.success(), "{early:?}");
    let waiting = checkout.listed("traced");
    assert_eq!(
        waiting["last"]["run"], 1,
        "wait a full interval after the end: {waiting}, {early:?}"
    );
    assert_eq!(
        db.execute(
            "UPDATE schedule SET ended_at = ended_at - ?1
             WHERE name = 'traced' AND ended_run = 1",
            [interval_ms],
        )
        .unwrap(),
        1
    );
    let after = checkout.run(&["lane", "--name", "b", "--until-empty"]);
    let (stdout, stderr) = text(&after);
    assert!(after.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("scheduled function traced ran (run 2)"),
        "{stdout}"
    );
    let listed = checkout.listed("traced");
    assert_eq!(
        (&listed["last"]["holder"], &listed["last"]["ended_run"]),
        (&Value::from("b"), &Value::from(2)),
        "{listed}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_function_running_past_its_interval_is_stopped_and_its_error_says_so() {
    let mut checkout = Checkout::new();
    checkout.interval_secs = 2;
    let lane = checkout.lane("a", 10_000).wait_with_output().unwrap();
    let (stdout, stderr) = text(&lane);
    assert!(lane.status.success(), "{stdout}{stderr}");
    let listed = checkout.listed("traced");
    let error = listed["last"]["error"].as_str().unwrap_or_default();
    assert!(error.contains("ran past its interval of 2s"), "{listed}");
    assert!(
        !checkout.trace().iter().any(|line| line.starts_with("end")),
        "{:?}",
        checkout.trace()
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_lane_given_a_relative_state_dir_from_a_subdirectory_runs_its_functions_in_that_state() {
    let checkout = Checkout::new();
    let sub = checkout.root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let lane = checkout
        .command(&[
            "--state-dir",
            "../.wf",
            "lane",
            "--name",
            "a",
            "--until-empty",
        ])
        .current_dir(&sub)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    let (stdout, stderr) = text(&lane);
    assert!(lane.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("scheduled function traced ran (run 1)"),
        "{stdout}"
    );
    assert_eq!(checkout.trace().len(), 2, "{:?}", checkout.trace());
}

#[test]
fn running_an_unknown_function_names_the_ones_the_factory_has() {
    let checkout = Checkout::new();
    let refused = checkout.run(&["schedule", "run", "nope"]);
    assert!(!refused.status.success());
    let (_, stderr) = text(&refused);
    assert!(stderr.contains("fails, traced"), "{stderr}");
}

#[test]
fn a_need_on_a_probe_is_refused_unless_registered_and_its_error_or_detail_shows_in_tracker_show() {
    let checkout = Checkout::new();
    let refused = checkout.run(&[
        "tracker",
        "add",
        "typo",
        "--needs",
        "probe:registry-had:foo@2.0",
    ]);
    assert!(!refused.status.success(), "{refused:?}");
    let (_, stderr) = text(&refused);
    assert!(
        stderr.contains("no probe is registered under the name registry-had: this factory registers registry-has"),
        "{stderr}"
    );
    for (title, need) in [
        ("needs the registry", "probe:registry-has:unreachable"),
        ("uses foo 2", "probe:registry-has:foo@2.0"),
        ("after the millennium", "after:2000-01-01T00:00:00Z"),
    ] {
        let added = checkout.run(&["tracker", "add", title, "--needs", need]);
        assert!(added.status.success(), "{added:?}");
    }
    assert!(checkout.listed("probes")["last"].is_null());
    let ran = checkout.run(&["schedule", "run", "probes"]);
    let (stdout, stderr) = text(&ran);
    assert!(ran.status.success(), "{stdout}{stderr}");
    let (unreachable, _) = text(&checkout.run(&["tracker", "show", "1"]));
    assert!(
        unreachable
            .contains("waits on probe:registry-has:unreachable (could not tell when checked at")
            && unreachable.contains("the registry is unreachable"),
        "{unreachable}"
    );
    let (published, _) = text(&checkout.run(&["tracker", "show", "2"]));
    assert!(
        published.contains("needed probe:registry-has:foo@2.0 (met at")
            && published.contains("foo 2.0.1 is published"),
        "{published}"
    );
    let (passed, _) = text(&checkout.run(&["tracker", "show", "3"]));
    assert!(
        passed.contains("needed after:2000-01-01T00:00:00+00:00 (passed), met"),
        "{passed}"
    );
    let claimed = checkout.json(&["tracker", "claim", "--holder", "a"]);
    assert_eq!(claimed["unit"]["id"], 2, "{claimed}");
    let refused = checkout.run(&["tracker", "need", "3", "probe:registry-had:foo@2.0"]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        text(&refused)
            .1
            .contains("this factory registers registry-has"),
        "{refused:?}"
    );
}

#[test]
fn a_plan_with_a_kind_or_probe_the_factory_lacks_is_refused_whole() {
    let checkout = Checkout::new();
    let file = checkout.root.join("plan.jsonl");
    let add = |second: &str| {
        std::fs::write(&file, format!("{{\"title\":\"first\"}}\n{second}\n")).unwrap();
        checkout.run(&["tracker", "add", "--file", file.to_str().unwrap()])
    };
    for (second, says) in [
        (
            r#"{"title":"second","kind":"wiats"}"#,
            "line 2: this factory has no program for kind \"wiats\": its kinds are unit, waits",
        ),
        (
            r#"{"title":"second","needs":["probe:registry-had:x"]}"#,
            "line 2: no probe is registered under the name registry-had",
        ),
    ] {
        let refused = add(second);
        assert!(!refused.status.success(), "{refused:?}");
        let refused = String::from_utf8(refused.stderr).unwrap();
        assert!(refused.contains(says), "{refused}, not {says}");
        assert!(!checkout.state_dir.join("state.db").exists());
    }
    let added = add(r#"{"title":"second","kind":"waits","needs":["probe:registry-has:x"]}"#);
    assert!(added.status.success(), "{added:?}");
    assert_eq!(
        checkout
            .json(&["tracker", "list"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
