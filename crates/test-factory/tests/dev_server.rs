#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STARTS_AT_ONCE: usize = 6;
const SERVES: &str =
    "echo serving in \"$(pwd)\"; sleep 300 & echo child $!; [ -e broken ] && exit 3; wait";

struct World {
    dir: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn runs(pid: u32) -> bool {
    os::Processes::process(&os::Ps::default(), pid)
        .unwrap()
        .is_some_and(|listed| !listed.ended)
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.at("repo")).unwrap();
        let repo = world.at("repo");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&repo, &["worktree", "add", "-q", "../tree"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, checkout: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_own-runner"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(checkout))
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_TEST_SUPERVISES_ITS_JOBS", "1")
            .env("WF_TEST_DEV_SERVER", SERVES)
            .env("HOME", self.dir.path())
            .env("CLAUDE_CONFIG_DIR", self.at("no-claude"))
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::null());
        command
    }

    fn dev(&self, checkout: &str, args: &[&str]) -> Value {
        let args = [&["--json", "dev"], args].concat();
        let told = self.command(checkout, &args).output().unwrap();
        assert!(told.status.success(), "{args:?}: {told:?}");
        json_of(&told)
    }

    fn state(&self, checkout: &str) -> Value {
        self.dev(checkout, &["show", "web"])[0]["last_run"]["state"].clone()
    }

    fn a_session_calls(&self, checkout: &str, action: &str) -> String {
        let mut session = self
            .command(checkout, &["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "dev_server", "arguments": {"action": action, "name": "web"}},
        });
        let mut stdin = session.stdin.take().unwrap();
        writeln!(stdin, "{call}").unwrap();
        let mut answer = String::new();
        BufReader::new(session.stdout.take().unwrap())
            .read_line(&mut answer)
            .unwrap();
        drop(stdin);
        assert!(session.wait().unwrap().success());
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        let text = &answer["result"]["content"][0]["text"];
        text.as_str().unwrap().to_owned()
    }

    fn text(&self, checkout: &str, args: &[&str]) -> (String, String) {
        let told = self.command(checkout, args).output().unwrap();
        assert!(told.status.success(), "{args:?}: {told:?}");
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        (text(&told.stdout), text(&told.stderr))
    }

    fn remove_tree(&self) -> String {
        let tree = self.at("tree").canonicalize().unwrap();
        git(
            &self.at("repo"),
            &["worktree", "remove", "--force", "../tree"],
        );
        tree.display().to_string()
    }

    fn child_of(&self, checkout: &str) -> u32 {
        let shown = self.dev(checkout, &["show", "web"]);
        let log = shown[0]["last_run"]["log"].as_str().unwrap();
        let named = || {
            let said = std::fs::read_to_string(log).unwrap();
            let (_, after) = said.split_once("child ")?;
            after.split_once('\n')?.0.parse().ok()
        };
        test_services::until("the server to name its child", || named().is_some());
        named().unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for checkout in ["repo", "tree"] {
            let _ = self.command(checkout, &["dev", "stop", "web"]).output();
        }
    }
}

#[test]
fn processes_that_start_the_same_server_at_the_same_moment_all_name_its_one_job() {
    let world = World::new();
    assert_eq!(world.state("repo"), Value::Null);
    let starting: Vec<_> = (0..STARTS_AT_ONCE)
        .map(|_| {
            world
                .command("repo", &["--json", "dev", "start", "web"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let started: Vec<Value> = starting
        .into_iter()
        .map(|starting| {
            let told = starting.wait_with_output().unwrap();
            assert!(told.status.success(), "{told:?}");
            json_of(&told)
        })
        .collect();
    let first = started
        .iter()
        .filter(|told| told["already_running"] == false)
        .count();
    assert_eq!(first, 1, "{started:?}");
    for told in &started {
        assert_eq!(told["last_run"]["job"], started[0]["last_run"]["job"]);
    }
    let listed = world.command("repo", &["--json", "job", "list"]).output();
    assert_eq!(json_of(&listed.unwrap()).as_array().unwrap().len(), 1);
}

#[test]
fn stopping_a_trees_server_ends_its_children_and_leaves_the_other_trees_server() {
    let world = World::new();
    for checkout in ["repo", "tree"] {
        assert_eq!(
            world.dev(checkout, &["start", "web"])["already_running"],
            false
        );
    }
    let (here, there) = (world.child_of("repo"), world.child_of("tree"));
    assert!(runs(here) && runs(there));
    let stopped = world.dev("repo", &["stop", "web"]);
    assert_eq!(stopped["last_run"]["state"], "stopped");
    test_services::until("the server's child to be gone", || !runs(here));
    assert_eq!(world.state("repo"), "stopped");
    assert_eq!(world.state("tree"), "running");
    assert!(runs(there));
}

#[test]
fn a_server_outlives_the_session_that_started_it_and_another_reads_and_stops_it() {
    let world = World::new();
    let started = world.a_session_calls("repo", "start");
    assert!(started.starts_with("started: "), "{started}");
    let child = world.child_of("repo");
    let shown = world.a_session_calls("repo", "show");
    let serving = format!(
        "serving in {}",
        world.at("repo").canonicalize().unwrap().display()
    );
    assert!(
        shown.contains("is running as job 1, since")
            && shown.contains("/jobs/1.out")
            && shown.contains(&serving),
        "{shown}"
    );
    let again = world.a_session_calls("repo", "start");
    assert!(again.starts_with("not started again: "), "{again}");
    let stopped = world.a_session_calls("repo", "stop");
    assert!(stopped.starts_with("stopped: "), "{stopped}");
    test_services::until("the server's child to be gone", || !runs(child));
}

#[test]
fn the_next_dev_command_stops_the_server_of_a_removed_work_tree_and_says_and_logs_so() {
    let world = World::new();
    for checkout in ["repo", "tree"] {
        world.dev(checkout, &["start", "web"]);
    }
    let (room, _) = world.text("repo", &["job", "room"]);
    let tree = world.remove_tree();
    assert!(
        room.contains(&format!("dev server web of {tree}, job 2, holds")),
        "{room}"
    );
    let (listed, said) = world.text("repo", &["dev", "list"]);
    assert!(
        said.contains(&format!("stopped the dev server web of {tree}, job 2")),
        "{said}"
    );
    assert!(!listed.contains(&tree), "{listed}");
    assert!(listed.contains("(this one)"), "{listed}");
    let (log, _) = world.text("repo", &["log", "--name", "dev_server.checkout_gone"]);
    assert!(log.contains(&tree), "{log}");
}

#[test]
fn a_tool_server_that_starts_stops_the_server_of_a_removed_work_tree() {
    let world = World::new();
    world.dev("tree", &["start", "web"]);
    let child = world.child_of("tree");
    world.remove_tree();
    world.a_session_calls("repo", "show");
    test_services::until("the server's child to be gone", || !runs(child));
}

#[test]
fn a_server_that_died_is_shown_with_its_last_lines_and_start_begins_a_new_one() {
    let world = World::new();
    let broken = world.at("repo").join("broken");
    std::fs::write(&broken, "").unwrap();
    let started = world.command("repo", &["dev", "start", "web"]).output();
    drop(started.unwrap());
    test_services::until("the server to die", || world.state("repo") == "exited");
    let shown = world.dev("repo", &["show", "web"]);
    let run = &shown[0]["last_run"];
    assert_eq!(run["ended"], json!({"how": "exited", "code": 3}));
    assert!(run["log_tail"].as_str().unwrap().contains("serving in"));
    std::fs::remove_file(broken).unwrap();
    let started = world.dev("repo", &["start", "web"]);
    assert_eq!(started["last_run"]["job"], 2, "{started}");
    assert_eq!(world.state("repo"), "running");
}
