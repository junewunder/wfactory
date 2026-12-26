#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::command_in_world;
use test_services::{OwnedServices, own_services};

const REPO: &str = "wf-test/no-such-repo";
const WAIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(250);

struct World {
    _services: Option<OwnedServices>,
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn runtime_service_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("a systemd user session");
    PathBuf::from(runtime).join("systemd").join("user")
}

fn issue(number: u64, labels: &[&str]) -> Value {
    json!({
        "number": number,
        "title": format!("issue {number}"),
        "body": format!("what issue {number} asks for"),
        "state": "OPEN",
        "url": format!("https://github.test/{REPO}/issues/{number}"),
        "labels": labels.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>(),
        "assignees": [],
        "comments": [],
    })
}

impl World {
    fn new(issues: &[Value]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&root, &["clone", "-q", "origin.git", "repo"]);
        let repo = root.join("repo");
        std::fs::write(repo.join(".gitignore"), ".wf/\n").unwrap();
        std::fs::write(repo.join("README"), "a factory with two trackers\n").unwrap();
        git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "seed"]);
        git(&repo, &["push", "-q", "origin", "main"]);
        let gh = root.join("gh");
        std::fs::create_dir_all(&gh).unwrap();
        std::fs::write(gh.join("issues.json"), json!(issues).to_string()).unwrap();
        let wrapper = root.join("gh.sh");
        os::write_program(
            &wrapper,
            format!(
                "#!/bin/sh\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec '{}' \"$@\"\n",
                gh.display(),
                root.join("origin.git").display(),
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fake_gh.py")
                    .display()
            ),
        )
        .unwrap();
        os::write_program(root.join("bin/claude"), "#!/bin/sh\nexit 1\n").unwrap();
        World {
            _services: None,
            _dir: dir,
            root,
            repo,
        }
    }

    fn factory(&self, args: &[&str]) -> Command {
        self.factory_in(&self.repo, args)
    }

    fn another_machine(&self, name: &str) -> PathBuf {
        git(&self.root, &["clone", "-q", "origin.git", name]);
        self.root.join(name)
    }

    fn pull_requests(&self) -> Vec<Value> {
        let path = self.root.join("gh").join("prs.json");
        let text = std::fs::read_to_string(path).unwrap_or_else(|_| String::from("[]"));
        serde_json::from_str::<Value>(&text)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    }

    fn work_logs_its_claim(&self) {
        let script = self.root.join("work.sh");
        os::write_program(
            &script,
            format!(
                "#!/bin/sh\ngit log -1 --format=%s >> '{}'\n",
                self.root.join("worked.log").display()
            ),
        )
        .unwrap();
    }

    fn units_in(&self, checkout: &Path) -> Vec<Value> {
        let output = self
            .factory_in(checkout, &["--json", "tracker", "list"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    }

    fn factory_in(&self, checkout: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world("timeout", &self.root);
        let inherited = std::env::var_os("PATH").unwrap();
        let path = std::iter::once(self.root.join("bin")).chain(std::env::split_paths(&inherited));
        command
            .env("PATH", std::env::join_paths(path).unwrap())
            .args(["--kill-after=10", "240", env!("CARGO_BIN_EXE_two-trackers")])
            .args(args)
            .current_dir(checkout)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("WF_SERVICE_DIR", runtime_service_dir())
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env("WF_FRESH_ISSUES", "1")
            .env(two_trackers::GH_VAR, self.root.join("gh.sh"))
            .env(two_trackers::POLL_MS_VAR, "100")
            .env(two_trackers::REPO_VAR, REPO);
        if self.root.join("work.sh").exists() {
            command.env(two_trackers::WORK_VAR, self.root.join("work.sh"));
        }
        command
    }

    fn ran(&self, args: &[&str]) -> Output {
        let output = self.factory(args).output().unwrap();
        assert!(
            output.status.success(),
            "two-trackers {args:?} failed or ran past four minutes: {output:?}"
        );
        output
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut with_json = vec!["--json"];
        with_json.extend_from_slice(args);
        serde_json::from_slice(&self.ran(&with_json).stdout).unwrap()
    }

    fn lane(&self, name: &str, kind: &str) -> String {
        let output = self.ran(&["lane", "--name", name, "--kind", kind, "--until-empty"]);
        String::from_utf8(output.stdout).unwrap()
    }

    fn add_grind(&self, title: &str) {
        self.json(&["tracker", "add", title, "--kind", two_trackers::GRIND_KIND]);
    }

    fn units(&self) -> Vec<Value> {
        self.json(&["tracker", "list"]).as_array().unwrap().clone()
    }

    fn issues(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.root.join("gh").join("issues.json")).unwrap();
        serde_json::from_str::<Value>(&text)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    }

    fn issue(&self, number: u64) -> Value {
        self.issues()
            .into_iter()
            .find(|issue| issue["number"] == number)
            .unwrap()
    }

    fn work_closes(&self, number: u64) {
        let script = self.root.join("work.sh");
        os::write_program(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json
path = "{issues}"
issues = json.load(open(path))
for issue in issues:
    if issue["number"] == {number}:
        issue["state"] = "CLOSED"
json.dump(issues, open(path, "w"))
"#,
                issues = self.root.join("gh").join("issues.json").display(),
            ),
        )
        .unwrap();
    }

    fn own_the_keeper(&mut self) {
        self.ran(&["job", "sweep"]);
        let tail = self.store_tail();
        let keeper = format!("wf-keeper-{tail}");
        let service_dir = runtime_service_dir();
        self._services = Some(own_services(
            &[format!("{keeper}.service"), format!("wf-{tail}-*")],
            &[
                service_dir.join(format!("{keeper}.service")),
                service_dir
                    .join("default.target.wants")
                    .join(format!("{keeper}.service")),
            ],
        ));
    }

    fn store_tail(&self) -> String {
        let shown = self.json(&["tracker", "list"]);
        assert!(shown.is_array());
        let db = rusqlite::Connection::open(self.repo.join(".wf").join("state.db")).unwrap();
        let id: String = db
            .query_row("SELECT value FROM meta WHERE key = 'store_id'", [], |row| {
                row.get(0)
            })
            .unwrap();
        let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
        hex[hex.len() - 8..].to_owned()
    }
}

fn keys(units: &[Value]) -> Vec<String> {
    let mut keys: Vec<String> = units
        .iter()
        .filter_map(|unit| unit["key"].as_str().map(str::to_owned))
        .collect();
    keys.sort();
    keys
}

fn state_of(units: &[Value], key: &str) -> String {
    units
        .iter()
        .find(|unit| unit["key"] == key)
        .unwrap_or_else(|| panic!("no unit under {key} in {units:?}"))["state"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn key(number: u64) -> String {
    format!("github:{REPO}#{number}")
}

#[test]
fn each_kind_of_lane_takes_only_from_its_own_tracker() {
    let world = World::new(&[
        issue(1, &["lane"]),
        issue(2, &["lane"]),
        issue(3, &["owner"]),
    ]);
    world.add_grind("grind one");
    let printed = world.lane("g", two_trackers::QUEUE_LANE);
    assert!(
        printed.contains("unit 1 at attempt 1: finished"),
        "{printed}"
    );
    let units = world.units();
    assert_eq!(units.len(), 1, "a grind lane reads no issue: {units:?}");
    assert_eq!(units[0]["state"], "done");
    let printed = world.lane("i", two_trackers::ISSUES_LANE);
    assert_eq!(printed.lines().count(), 2, "{printed}");
    let units = world.units();
    assert_eq!(keys(&units), [key(1), key(2)]);
    for number in [1, 2] {
        assert_eq!(state_of(&units, &key(number)), "done");
        let told = world.issue(number);
        assert_eq!(told["state"], "CLOSED");
        let comments: Vec<&str> = told["comments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|comment| comment.as_str().unwrap())
            .collect();
        assert_eq!(comments.len(), 1, "{comments:?}");
        assert!(comments[0].contains("finished this issue"));
    }
    let drafts = world.pull_requests();
    assert_eq!(drafts.len(), 2, "one draft per issue taken: {drafts:?}");
    for draft in &drafts {
        assert_eq!(
            draft["state"], "CLOSED",
            "a finished unit closes its draft: {draft}"
        );
        assert!(draft["draft"].as_bool().unwrap());
    }
    assert_eq!(world.issue(3)["state"], "OPEN");
    assert!(world.issue(3)["comments"].as_array().unwrap().is_empty());
}

#[test]
fn a_grind_lane_leaves_an_issue_handed_back_to_the_issues_lane() {
    let world = World::new(&[issue(1, &["lane"])]);
    os::write_program(world.root.join("work.sh"), "#!/bin/sh\nexit 1\n").unwrap();
    world.ran(&[
        "lane",
        "--name",
        "i",
        "--kind",
        two_trackers::ISSUES_LANE,
        "--once",
    ]);
    let units = world.units();
    assert_eq!(state_of(&units, &key(1)), "queued");
    assert_eq!(units[0]["labels"], json!([two_trackers::GITHUB_LABEL]));
    std::fs::remove_file(world.root.join("work.sh")).unwrap();
    let printed = world.lane("g", two_trackers::QUEUE_LANE);
    assert!(printed.is_empty(), "{printed}");
    assert_eq!(state_of(&world.units(), &key(1)), "queued");
    let printed = world.lane("i", two_trackers::ISSUES_LANE);
    assert!(
        printed.contains("unit 1 at attempt 2: finished"),
        "{printed}"
    );
    let units = world.units();
    assert_eq!(units.len(), 1, "the issue kept its one unit: {units:?}");
    assert_eq!(world.issue(1)["state"], "CLOSED");
}

#[test]
fn an_issue_closed_while_its_unit_works_it_is_set_aside() {
    let world = World::new(&[issue(4, &["lane"])]);
    world.work_closes(4);
    world.lane("i", two_trackers::ISSUES_LANE);
    let units = world.units();
    assert_eq!(state_of(&units, &key(4)), "parked");
    let comments = world.issue(4)["comments"].as_array().unwrap().clone();
    assert!(comments.is_empty(), "{comments:?}");
}

#[test]
fn an_issue_closed_after_its_unit_was_handed_back_is_set_aside_not_stranded() {
    let world = World::new(&[issue(5, &["lane"])]);
    os::write_program(world.root.join("work.sh"), "#!/bin/sh\nexit 1\n").unwrap();
    world.ran(&[
        "lane",
        "--name",
        "i",
        "--kind",
        two_trackers::ISSUES_LANE,
        "--once",
    ]);
    assert_eq!(state_of(&world.units(), &key(5)), "queued");
    std::fs::remove_file(world.root.join("work.sh")).unwrap();
    let path = world.root.join("gh").join("issues.json");
    let mut issues = world.issues();
    issues[0]["state"] = json!("CLOSED");
    std::fs::write(&path, json!(issues).to_string()).unwrap();
    world.lane("i", two_trackers::ISSUES_LANE);
    assert_eq!(state_of(&world.units(), &key(5)), "parked");
}

#[test]
fn separate_lanes_share_an_empty_listing_unless_asked_to_list_afresh() {
    let world = World::new(&[]);
    for name in ["first", "second"] {
        let output = world
            .factory(&[
                "lane",
                "--name",
                name,
                "--kind",
                two_trackers::ISSUES_LANE,
                "--once",
            ])
            .env_remove("WF_FRESH_ISSUES")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let calls = std::fs::read_to_string(world.root.join("gh/calls")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "share the listing across processes: {calls}"
    );
    std::fs::write(
        world.root.join("gh/issues.json"),
        json!([issue(1, &["lane"])]).to_string(),
    )
    .unwrap();
    world.lane("fresh", two_trackers::ISSUES_LANE);
    assert_eq!(world.issue(1)["state"], "CLOSED", "honor WF_FRESH_ISSUES");
}

#[test]
fn two_lanes_of_the_issues_kind_never_take_one_issue() {
    let issues: Vec<Value> = (1..=6).map(|number| issue(number, &["lane"])).collect();
    let world = World::new(&issues);
    let lanes: Vec<_> = ["i1", "i2", "i3"]
        .iter()
        .map(|name| {
            world
                .factory(&[
                    "lane",
                    "--name",
                    name,
                    "--kind",
                    two_trackers::ISSUES_LANE,
                    "--until-empty",
                ])
                .spawn()
                .unwrap()
        })
        .collect();
    for mut lane in lanes {
        assert!(lane.wait().unwrap().success());
    }
    let units = world.units();
    assert_eq!(
        keys(&units),
        (1..=6).map(key).collect::<Vec<_>>(),
        "one unit per issue: {units:?}"
    );
    for number in 1..=6 {
        let told = world.issue(number);
        assert_eq!(told["state"], "CLOSED");
        assert_eq!(told["comments"].as_array().unwrap().len(), 1, "{told}");
    }
}

#[test]
fn two_machines_never_work_one_issue() {
    let issues: Vec<Value> = (1..=6).map(|number| issue(number, &["lane"])).collect();
    let world = World::new(&issues);
    world.work_logs_its_claim();
    let second = world.another_machine("second");
    let checkouts = [world.repo.clone(), second.clone()];
    let lanes: Vec<_> = checkouts
        .iter()
        .flat_map(|checkout| {
            ["i1", "i2"].map(|name| {
                world
                    .factory_in(
                        checkout,
                        &[
                            "lane",
                            "--name",
                            name,
                            "--kind",
                            two_trackers::ISSUES_LANE,
                            "--until-empty",
                        ],
                    )
                    .spawn()
                    .unwrap()
            })
        })
        .collect();
    for mut lane in lanes {
        assert!(lane.wait().unwrap().success());
    }
    let worked = std::fs::read_to_string(world.root.join("worked.log")).unwrap();
    let mut worked: Vec<&str> = worked.lines().collect();
    worked.sort_unstable();
    let mut expected: Vec<String> = (1..=6)
        .map(|number| format!("Take {REPO}#{number}"))
        .collect();
    expected.sort();
    assert_eq!(worked, expected, "each issue worked once, on one machine");
    let units: Vec<Value> = checkouts
        .iter()
        .flat_map(|checkout| world.units_in(checkout))
        .collect();
    for number in 1..=6 {
        let told = world.issue(number);
        assert_eq!(told["state"], "CLOSED");
        assert_eq!(told["comments"].as_array().unwrap().len(), 1, "{told}");
        let done = units
            .iter()
            .filter(|unit| unit["key"] == key(number) && unit["state"] == "done")
            .count();
        assert_eq!(done, 1, "{units:?}");
        assert!(
            units
                .iter()
                .filter(|unit| unit["key"] == key(number))
                .all(|unit| unit["state"] == "done" || unit["state"] == "dropped"),
            "{units:?}"
        );
    }
}

#[test]
fn an_issues_lane_that_cannot_reach_github_takes_nothing_and_says_why() {
    let world = World::new(&[issue(1, &["lane"])]);
    std::fs::write(world.root.join("gh").join("unreachable"), "").unwrap();
    let output = world.ran(&[
        "lane",
        "--name",
        "i",
        "--kind",
        two_trackers::ISSUES_LANE,
        "--until-empty",
    ]);
    assert!(output.stdout.is_empty(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(
        said.contains("lane.take_failed") && said.contains("error connecting"),
        "{said}"
    );
    assert!(world.units().is_empty());
    let logged = world.json(&["log", "--name", "lane.take_failed"]);
    let logged = logged.as_array().unwrap();
    assert!(!logged.is_empty());
    assert!(
        logged[0].to_string().contains("error connecting"),
        "{logged:?}"
    );
}

#[test]
fn a_kind_of_lane_the_factory_does_not_name_is_refused_with_its_kinds() {
    let world = World::new(&[]);
    for args in [
        vec!["lane", "--name", "x", "--kind", "nope", "--once"],
        vec!["up", "--kind", "nope=1"],
    ] {
        let output = world.factory(&args).output().unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(
            said.contains("names no kind of lane \"nope\": its kinds are grind, issues"),
            "{said}"
        );
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on real services measures its deadline on the clock"
)]
fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < WAIT,
            "still waiting after {WAIT:?}: {what}"
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn up_runs_lanes_of_each_kind_the_run_names() {
    let mut world = World::new(&[issue(1, &["lane"]), issue(2, &["lane"])]);
    world.add_grind("grind one");
    world.add_grind("grind two");
    world.own_the_keeper();
    let up = world.json(&["up", "--kind", "grind=1", "--kind", "issues=1"]);
    assert_eq!(up["run"]["lanes"], 2);
    assert_eq!(up["run"]["kinds"], json!(["grind", "issues"]));
    let status = String::from_utf8(world.ran(&["status"]).stdout).unwrap();
    assert!(
        status.contains("2 lanes (1 grind, 1 issues) and a lander"),
        "{status}"
    );
    until("every unit and issue is done", || {
        let units = world.units();
        units.len() == 4 && units.iter().all(|unit| unit["state"] == "done")
    });
    let units = world.units();
    let holders: Vec<(String, String)> = units
        .iter()
        .map(|unit| {
            let claimed_by = world.json(&["tracker", "show", &unit["id"].to_string()]);
            let holder = claimed_by["transitions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["event"] == "claim")
                .unwrap()["actor"]
                .as_str()
                .unwrap()
                .to_owned();
            (unit["kind"].as_str().unwrap().to_owned(), holder)
        })
        .collect();
    for (kind, holder) in &holders {
        let expected = if kind == two_trackers::GRIND_KIND {
            "lane-1"
        } else {
            "lane-2"
        };
        assert_eq!(holder, expected, "{holders:?}");
    }
    world.json(&["down", "--now"]);
    until("the run closes", || {
        world.json(&["status"])["run"].is_null()
    });
}

const MADE_UP_TOKEN: &str = "gho_made-up-token-of-a-fake-gh";

fn holds(dir: &Path, text: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        path.is_file()
            && std::fs::read(&path)
                .unwrap()
                .windows(text.len())
                .any(|window| window == text.as_bytes())
    })
}

fn says(output: &Output, text: &str) -> bool {
    [&output.stdout, &output.stderr]
        .iter()
        .any(|stream| String::from_utf8_lossy(stream).contains(text))
}

#[test]
fn up_refuses_while_gh_holds_no_sign_in_for_the_checkouts_host() {
    let world = World::new(&[issue(1, &["lane"])]);
    let gh = world.root.join("gh");
    std::fs::write(gh.join("signed_out"), "").unwrap();
    std::fs::write(gh.join("token"), MADE_UP_TOKEN).unwrap();
    let elsewhere = "https://git.example.test/o/r";
    git(&world.repo, &["remote", "set-url", "origin", elsewhere]);
    for args in [&["up", "--dry-run"][..], &["up", "--lanes", "1"]] {
        let output = world.factory(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(
            says(&output, "gh auth login --hostname git.example.test"),
            "{args:?}: {output:?}"
        );
        assert!(!says(&output, MADE_UP_TOKEN), "{args:?}: {output:?}");
    }
    let state = world.repo.join(".wf");
    assert!(!state.join("state.db").exists(), "no run was opened");
    assert!(
        holds(&state, "auth token --hostname git.example.test"),
        "the log names the call"
    );
    let logged = world.ran(&["log", "--level", "debug"]);
    assert!(
        says(&logged, "auth token --hostname git.example.test"),
        "{logged:?}"
    );
    assert!(!state.join("state.db").exists(), "log made no state");
    assert!(!holds(&state, MADE_UP_TOKEN));
}

#[test]
fn up_starts_signed_in_while_github_is_unreachable_and_keeps_the_token_to_itself() {
    let mut world = World::new(&[]);
    let gh = world.root.join("gh");
    std::fs::write(gh.join("unreachable"), "").unwrap();
    std::fs::write(gh.join("token"), MADE_UP_TOKEN).unwrap();
    world.own_the_keeper();
    for args in [
        &["up", "--kind", "issues=1", "--dry-run"][..],
        &["up", "--kind", "issues=1"],
    ] {
        let output = world.ran(args);
        assert!(!says(&output, MADE_UP_TOKEN), "{args:?}: {output:?}");
    }
    assert!(!world.json(&["status"])["run"].is_null());
    world.json(&["down", "--now"]);
    until("the run closes", || {
        world.json(&["status"])["run"].is_null()
    });
    assert!(!holds(&world.repo.join(".wf"), MADE_UP_TOKEN));
}

#[test]
fn up_and_status_warn_of_a_sign_in_a_reboot_ends_only_while_gh_keeps_it_in_a_keyring() {
    let mut world = World::new(&[]);
    let keyring = world.root.join("gh").join("in_keyring");
    std::fs::write(&keyring, "").unwrap();
    world.own_the_keeper();
    let command = "gh auth login --hostname github.com --insecure-storage";
    let warns = |args: &[&str]| {
        let output = world.ran(args);
        assert_eq!(
            says(&output, "after a reboot the lanes"),
            says(&output, command),
            "{args:?}: {output:?}"
        );
        assert_eq!(
            says(&output, command),
            says(&output, "plain text"),
            "{args:?}: {output:?}"
        );
        says(&output, command)
    };
    assert!(!warns(&["status"]), "no run is open");
    let ups = [
        &["up", "--kind", "issues=1", "--dry-run"][..],
        &["up", "--kind", "issues=1"],
    ];
    for args in ups.into_iter().chain([&["status"][..]]) {
        assert!(warns(args), "{args:?}");
    }
    let shown = world.json(&["status"]);
    assert_eq!(shown["sign_in_lost_at_reboot"]["command"], command);
    std::fs::remove_file(&keyring).unwrap();
    for args in ups.into_iter().chain([&["status"][..]]) {
        assert!(!warns(args), "{args:?}");
    }
    world.json(&["down", "--now"]);
    until("the run closes", || {
        world.json(&["status"])["run"].is_null()
    });
}

#[test]
fn a_sessions_github_reads_share_the_machine_wait_with_lanes() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let world = World::new(&[issue(1, &["lane"])]);
    let mut server = world
        .factory(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut request = |method: &str, params: Value| {
        let line = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        writeln!(input, "{line}").unwrap();
        let mut reply = String::new();
        output.read_line(&mut reply).unwrap();
        serde_json::from_str::<Value>(&reply).unwrap()["result"].clone()
    };
    let init = request("initialize", json!({}));
    assert!(
        init["instructions"]
            .as_str()
            .unwrap()
            .contains("github_read"),
        "tell sessions how to share the wait: {init}"
    );
    let mut read = |kind: &str| {
        request(
            "tools/call",
            json!({"name":"github_read","arguments":{"kind":kind,"number":1}}),
        )
    };
    assert_eq!(read("close")["isError"], true, "only offer reads");
    let answer = read("issue");
    assert_eq!(answer["isError"], false, "{answer}");
    assert!(
        answer["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("what issue 1 asks for")
    );
    os::write_program(world.root.join("gh.sh"), "#!/bin/sh\necho \"$*\" >> \"$0.calls\"\necho 'GraphQL: API rate limit already exceeded' >&2\nexit 1\n").unwrap();
    for kind in ["pr", "job"] {
        let answer = read(kind);
        assert_eq!(answer["isError"], true, "{answer}");
        assert!(
            answer["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("until"),
            "{answer}"
        );
    }
    drop(input);
    assert!(server.wait().unwrap().success());
    world.ran(&[
        "lane",
        "--name",
        "i",
        "--kind",
        two_trackers::ISSUES_LANE,
        "--once",
    ]);
    let calls = std::fs::read_to_string(world.root.join("gh.sh.calls")).unwrap();
    assert_eq!(
        calls.lines().count(),
        2,
        "only the refused view and rate_limit should run: {calls}"
    );
    assert!(
        calls.starts_with("pr view 1 ") && calls.ends_with("api rate_limit\n"),
        "{calls}"
    );
}

#[test]
fn separate_lane_processes_share_the_five_minute_wait_for_an_issue_held_elsewhere() {
    let world = World::new(&[issue(1, &["lane"])]);
    std::fs::write(
        world.root.join("gh/prs.json"),
        json!([{
            "number": 2,
            "branch": "elsewhere",
            "state": "OPEN",
            "draft": true,
            "created": "2026-01-01T00:00:00Z",
            "body": format!("Closes {REPO}#1"),
        }])
        .to_string(),
    )
    .unwrap();
    let lane = |name: &str| {
        world
            .factory(&[
                "lane",
                "--name",
                name,
                "--kind",
                two_trackers::ISSUES_LANE,
                "--once",
            ])
            .env_remove("WF_FRESH_ISSUES")
            .spawn()
            .unwrap()
    };
    let lanes = [lane("first"), lane("second")];
    for mut process in lanes {
        assert!(process.wait().unwrap().success());
    }
    assert!(lane("first").wait().unwrap().success());
    let calls = std::fs::read_to_string(world.root.join("gh/calls")).unwrap();
    let commands: Vec<_> = calls
        .lines()
        .map(|call| {
            let args: Vec<String> = serde_json::from_str(call).unwrap();
            args[..2].join(" ")
        })
        .collect();
    assert_eq!(
        commands,
        [
            "issue list",
            "issue view",
            "pr view",
            &format!("api repos/{REPO}/collaborators/keeper/permission")
        ],
        "share the listing, both views and the permission lookup across lanes and restarts: {calls}"
    );
}
