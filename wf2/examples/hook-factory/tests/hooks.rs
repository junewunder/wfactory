#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

const FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");

struct Checkout {
    _dir: tempfile::TempDir,
    root: PathBuf,
    state_dir: PathBuf,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let state_dir = root.join(".wf");
        Checkout {
            _dir: dir,
            root,
            state_dir,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(FACTORY);
        command
            .args(args)
            .current_dir(&self.root)
            .env("WF_STATE_DIR", &self.state_dir)
            .env_remove("HOOK_CLASH")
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

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..1200 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("waited a minute for {what}");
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
fn a_factorys_own_command_runs_beside_the_built_ins_with_the_tracker_in_hand() {
    let checkout = Checkout::new();
    for (title, kind) in [("a", "unit"), ("b", "unit"), ("c", "other")] {
        let added = checkout.run(&["tracker", "add", title, "--kind", kind]);
        assert!(added.status.success(), "{added:?}");
    }
    let counted = checkout.json(&["count", "--kind", "unit"]);
    assert_eq!(counted["count"], 2, "{counted}");
    let (stdout, _) = text(&checkout.run(&["count", "--kind", "other"]));
    assert_eq!(stdout.trim(), "1 units of kind other");
    let (help, _) = text(&checkout.run(&["--help"]));
    assert!(
        help.contains("count") && help.contains("schedule"),
        "{help}"
    );
}

#[test]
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
    assert_eq!(checkout.listed("fails")["last"]["run"], 2);
}

fn hook_missing() -> &'static str {
    "the planner's data is missing"
}

#[test]
fn lanes_started_together_never_run_one_function_at_once() {
    let checkout = Checkout::new();
    let lanes: Vec<Child> = ["a", "b", "c"]
        .iter()
        .map(|name| checkout.lane(name, 500))
        .collect();
    for lane in lanes {
        let output = lane.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let trace = checkout.trace();
    let starts = trace
        .iter()
        .filter(|line| line.starts_with("start"))
        .count();
    assert!(starts >= 1, "{trace:?}");
    for pair in trace.chunks(2) {
        let pid = pair[0].strip_prefix("start ").unwrap();
        assert_eq!(pair.get(1), Some(&format!("end {pid}")), "{trace:?}");
    }
    assert_eq!(
        checkout.listed("traced")["last"]["run"],
        u64::try_from(starts).unwrap()
    );
}

#[test]
fn a_function_whose_lane_died_mid_run_is_taken_again_after_its_interval() {
    let checkout = Checkout::new();
    let mut died = checkout.lane("a", 60_000);
    wait_for("the first run to start", || {
        checkout
            .trace()
            .iter()
            .any(|line| line.starts_with("start"))
    });
    died.kill().unwrap();
    died.wait().unwrap();
    let first: Vec<String> = checkout.trace();
    let orphan = first[0].strip_prefix("start ").unwrap().to_owned();
    wait_for("its run to stop once the lane is gone", || {
        !PathBuf::from("/proc").join(&orphan).exists()
    });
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
    let early = checkout.run(&["lane", "--name", "b", "--until-empty"]);
    assert!(early.status.success(), "{early:?}");
    assert_eq!(checkout.listed("traced")["last"]["run"], 1, "not due yet");
    std::thread::sleep(Duration::from_millis(2100));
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
fn a_function_running_past_its_interval_is_stopped_and_its_error_says_so() {
    let checkout = Checkout::new();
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
fn a_lane_given_a_relative_state_dir_from_a_subdirectory_runs_its_functions_in_that_state() {
    let checkout = Checkout::new();
    let sub = checkout.root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let lane = Command::new(FACTORY)
        .args([
            "--state-dir",
            "../.wf",
            "lane",
            "--name",
            "a",
            "--until-empty",
        ])
        .current_dir(&sub)
        .env_remove("WF_STATE_DIR")
        .env_remove("HOOK_SLEEP_MS")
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
        passed.contains("needed after:2000-01-01T00:00:00Z (passed), met"),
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
