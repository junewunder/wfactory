#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::{Value, json};
use test_services::command_in_world;

const CHECKS_AND_JOBS: &str = r#"format = 1

[check.passes]
command = "test \"$LAMP\" = 'on now' && test ! -e broken"
time = "1m"
env = { LAMP = "on now" }

[check.fails]
command = ["sh", "-c", "echo the lamp is out; exit 1"]
time = "1m"

[job.sweep]
command = "true"
time = "1m"
"#;
const ONE_OTHER_CHECK: &str =
    "format = 1\n\n[check.of-the-tree]\ncommand = \"true\"\ntime = \"1m\"\n";
const TWO_MISTAKES: &str =
    "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = 5\n\n[job.sweep]\ntime = \"1m\"\n";

const LINT: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";
const LINT_AND_TYPES: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n\n[check.types]\ncommand = \"echo typed\"\ntime = \"1m\"\n";
const LINT_AND_A_STRANGERS: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n\n[check.strange]\ncommand = \"touch ran\"\ntime = \"1m\"\n";

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
}

fn git(folder: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

impl Checkout {
    fn without_the_file() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        Checkout { dir, root }
    }

    fn holding(file: &str) -> Checkout {
        let checkout = Checkout::without_the_file();
        checkout.write(file);
        checkout
    }

    fn accepted(file: &str) -> Checkout {
        let checkout = Checkout::holding(file);
        checkout.accepts();
        checkout
    }

    fn cloned_from_one_holding(file: &str) -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().canonicalize().unwrap();
        let checkout = Checkout {
            dir,
            root: world.join("repo"),
        };
        let upstream = checkout.upstream();
        std::fs::create_dir(&upstream).unwrap();
        git(&upstream, &["init", "-q", "-b", "main"]);
        checkout.commit_upstream(file);
        git(&world, &["clone", "-q", upstream.to_str().unwrap(), "repo"]);
        checkout
    }

    fn upstream(&self) -> PathBuf {
        self.root.with_file_name("upstream")
    }

    fn commit_upstream(&self, file: &str) {
        commit(&self.upstream(), file);
    }

    fn offered(&self) -> Vec<String> {
        let tools = self.mcp_in(&self.root).tools();
        if tools.iter().all(|tool| tool["name"] != "run_check") {
            return Vec::new();
        }
        serde_json::from_value(choices(&tools, "run_check", "check")).unwrap()
    }

    fn kept(&self) -> usize {
        let kept = std::fs::read_dir(self.dir.path().join("trusted"));
        kept.map_or(0, Iterator::count)
    }

    fn trust_in_a_terminal(&self, folder: &Path, typed: &str, set: &[(&str, &str)]) -> Shown {
        self.in_a_terminal(folder, &["trust"], typed, set)
    }

    fn in_a_terminal(
        &self,
        folder: &Path,
        args: &[&str],
        typed: &str,
        set: &[(&str, &str)],
    ) -> Shown {
        let master =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let screen = || {
            let mut options = File::options();
            options.read(true).write(true);
            options.open(name.to_str().unwrap()).unwrap()
        };
        let mut person = File::from(master);
        let mut command = self.command_in(folder, args);
        command.stdin(screen()).stdout(screen()).stderr(screen());
        let mut child = command.envs(set.iter().copied()).spawn().unwrap();
        drop(command);
        writeln!(person, "{typed}").unwrap();
        let mut shown = Vec::new();
        let _fails_once_the_last_screen_closed = person.read_to_end(&mut shown);
        Shown {
            code: child.wait().unwrap().code(),
            shown: String::from_utf8(shown).unwrap().replace("\r\n", "\n"),
        }
    }

    fn accepts_in(&self, folder: &Path) -> String {
        let trusted = self.trust_in_a_terminal(folder, "yes", &[]);
        assert_eq!(trusted.code, Some(0), "{}", trusted.shown);
        trusted.shown
    }

    fn accepts(&self) -> String {
        self.accepts_in(&self.root)
    }

    fn write(&self, file: &str) {
        std::fs::write(self.root.join("wf.toml"), file).unwrap();
    }

    fn command_in(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wf"), self.dir.path());
        command.args(args).current_dir(folder);
        let of_a_session = [
            "WF_STATE_DIR",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
        ];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
    }

    fn wf(&self, args: &[&str]) -> Output {
        let mut command = self.command_in(&self.root, args);
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let ran = self.wf(&[&["--json"], args].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn mcp_in(&self, folder: &Path) -> Mcp {
        let mut child = self
            .command_in(folder, &["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Mcp {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            instructions: String::new(),
        };
        let mut started = mcp.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        mcp.instructions = serde_json::from_value(started["instructions"].take()).unwrap();
        mcp
    }
}

struct Shown {
    code: Option<i32>,
    shown: String,
}

fn commit(folder: &Path, file: &str) {
    std::fs::write(folder.join("wf.toml"), file).unwrap();
    git(folder, &["add", "wf.toml"]);
    git(folder, &["commit", "-qm", "change the file"]);
}

struct Mcp {
    instructions: String,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn asks(&mut self, method: &str, params: &Value) {
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.stdin.as_mut().unwrap(), "{asked}").unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.asks(method, params);
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let mut reply: Value =
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("{method}: {line:?}"));
        reply["result"].take()
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> String {
        let result = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        assert_eq!(result["isError"], false, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn tools(&mut self) -> Vec<Value> {
        let mut listed = self.request("tools/list", &json!({}));
        serde_json::from_value(listed["tools"].take()).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn choices(tools: &[Value], tool: &str, argument: &str) -> Value {
    let found = tools.iter().find(|offered| offered["name"] == tool);
    let found = found.unwrap_or_else(|| panic!("no {tool} in {tools:?}"));
    found["inputSchema"]["properties"][argument]["enum"].clone()
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn a_repository_with_only_the_file_serves_its_checks_and_jobs_and_no_units() {
    let checkout = Checkout::accepted(CHECKS_AND_JOBS);
    let mut mcp = checkout.mcp_in(&checkout.root);
    let tools = mcp.tools();
    let checks = choices(&tools, "run_check", "check");
    for check in ["passes", "fails"] {
        assert!(
            checks.as_array().unwrap().contains(&json!(check)),
            "{checks}"
        );
    }
    assert_eq!(choices(&tools, "start_job", "name"), json!(["sweep"]));
    assert!(tools.iter().all(|tool| tool["name"] != "take"), "{tools:?}");

    let passed = mcp.call("run_check", &json!({"check": "passes"}));
    assert!(passed.contains("passed"), "{passed}");
    let failed = mcp.call("run_check", &json!({"check": "fails"}));
    assert!(
        failed.contains("failed") && failed.contains("the lamp is out"),
        "{failed}"
    );
    let started = mcp.call("start_job", &json!({"name": "sweep"}));
    assert!(started.contains("job "), "{started}");
    let jobs = checkout.json(&["job", "list"]);
    let last = jobs.as_array().unwrap().iter().map(|job| &job["id"]);
    let last = last.max_by_key(|id| id.as_i64()).unwrap().to_string();
    let ended = checkout.wf(&["job", "wait", &last]);
    assert!(ended.status.success(), "{ended:?}");

    std::fs::write(checkout.root.join("broken"), "").unwrap();
    let failed = checkout.wf(&["run-check", "passes"]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let shown = String::from_utf8(failed.stdout).unwrap();
    assert!(
        shown.contains("Changed between that pass and this failure: broken."),
        "{shown}"
    );
}

fn child_named_in(file: &Path) -> String {
    let written = || std::fs::read_to_string(file).unwrap_or_default();
    test_services::until("the child to be named", || written().ends_with('\n'));
    written().trim().to_owned()
}

fn still_runs(child: &str) -> bool {
    let looked = Command::new("ps")
        .args(["-o", "stat=", "-p", child])
        .output();
    let looked = String::from_utf8(looked.unwrap().stdout).unwrap();
    !looked.trim().is_empty() && !looked.starts_with('Z')
}

#[test]
fn a_session_that_lost_the_id_of_its_job_finds_it_and_stops_it_with_its_children() {
    let checkout = Checkout::accepted(
        "format = 1\n\n[job.sweep]\ncommand = [\"sh\", \"-c\", \"sleep 300 & echo $! > child; wait\"]\ntime = \"5m\"\n",
    );
    let mut mcp = checkout.mcp_in(&checkout.root);
    mcp.call("start_job", &json!({"name": "sweep"}));
    let listed = mcp.call("job", &json!({}));
    let id: i64 = listed
        .split_once("- job ")
        .and_then(|(_, rest)| rest.split_once(", sweep: "))
        .unwrap_or_else(|| panic!("{listed}"))
        .0
        .parse()
        .unwrap();
    let child = child_named_in(&checkout.root.join("child"));
    let runs = || still_runs(&child);
    assert!(runs());
    let stopped = mcp.call("job", &json!({"id": id, "stop": true}));
    assert!(
        stopped.contains("was stopped: the session that started it, "),
        "{stopped}"
    );
    assert!(!runs(), "the child {child} outlived the job: {stopped}");
}

#[test]
fn run_check_with_a_file_that_cannot_be_read_does_not_exit_as_a_failed_check_does() {
    let checkout = Checkout::holding(TWO_MISTAKES);
    let ran = checkout.wf(&["run-check", "fails"]);
    assert_eq!(ran.status.code(), Some(2), "{ran:?}");
}

#[test]
fn a_linked_worktree_offers_the_checks_of_its_own_file() {
    let checkout = Checkout::holding(CHECKS_AND_JOBS);
    git(&checkout.root, &["add", "wf.toml"]);
    git(&checkout.root, &["commit", "-qm", "first"]);
    git(&checkout.root, &["worktree", "add", "-q", "../tree"]);
    let tree = checkout.root.with_file_name("tree");
    std::fs::write(tree.join("wf.toml"), ONE_OTHER_CHECK).unwrap();
    checkout.accepts_in(&tree);
    let below = tree.join("below");
    std::fs::create_dir(&below).unwrap();
    for folder in [&tree, &below] {
        let checks = choices(&checkout.mcp_in(folder).tools(), "run_check", "check");
        let offered = checks.as_array().unwrap();
        assert!(offered.contains(&json!("of-the-tree")), "{checks}");
        assert!(!offered.contains(&json!("passes")), "{checks}");
    }
}

#[test]
fn a_file_with_mistakes_stops_what_needs_it_with_the_readers_words_and_nothing_else() {
    let checkout = Checkout::holding(TWO_MISTAKES);
    let of = |command: &str| {
        let refused = checkout.wf(&[command]);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        said(&refused)
    };
    let of_mcp = of("mcp");
    for line in [
        "wf.toml:5: check.lint.time: ",
        "wf.toml:7: job.sweep.command: ",
    ] {
        assert!(of_mcp.contains(line), "{of_mcp}");
    }
    assert_eq!(of("status"), of_mcp);
    assert!(!checkout.root.join(".wf").exists());

    checkout.json(&["tracker", "add", "a lamp"]);
    assert_eq!(checkout.json(&["job", "list"]), json!([]));
    let listed = checkout.wf(&["report", "tools", "--checkout", "."]);
    assert!(!said(&listed).contains("wf.toml"), "{listed:?}");
}

#[test]
fn commands_that_work_units_say_a_crate_is_needed_and_leave_no_run_open() {
    let checkout = Checkout::accepted(CHECKS_AND_JOBS);
    checkout.json(&["tracker", "add", "a lamp"]);
    for args in [
        &["up", "--lanes", "1"][..],
        &["up", "--dry-run"],
        &["lane", "--name", "a"],
        &["lander"],
        &["at", "23:59", "--", "up"],
        &["mcp", "--install"],
        &["install"],
        &["update"],
    ] {
        let refused = checkout.wf(args);
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {refused:?}");
        let why = said(&refused);
        assert!(why.contains("Rust crate"), "{args:?}: {why}");
        assert_eq!(why.trim_end().lines().count(), 1, "{args:?}: {why}");
    }
    let status = checkout.json(&["status"]);
    assert_eq!(status["run"], Value::Null, "{status}");
    assert!(
        status.get("mcp_json").is_none_or(Value::is_null),
        "{status}"
    );
    assert_eq!(checkout.json(&["at", "list"]), json!([]));
    assert!(!checkout.root.join(".mcp.json").exists());
}

#[test]
fn without_the_file_plain_wf_is_no_factory() {
    let checkout = Checkout::without_the_file();
    for command in ["mcp", "status"] {
        let refused = checkout.wf(&[command]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(said(&refused).contains("unrecognized subcommand"));
    }
    checkout.json(&["tracker", "add", "a lamp"]);
    let without = checkout.json(&["tracker", "list"]);
    checkout.write(CHECKS_AND_JOBS);
    assert_eq!(checkout.json(&["tracker", "list"]), without);
}

#[test]
fn a_new_clone_runs_and_offers_nothing_of_the_file_until_a_person_accepts_it() {
    let with_a_job = "\n[job.sweep]\ncommand = \"touch ran\"\ntime = \"1m\"\n";
    let file = [LINT_AND_A_STRANGERS, with_a_job].concat();
    let checkout = Checkout::cloned_from_one_holding(&file);
    let mut mcp = checkout.mcp_in(&checkout.root);
    let tools = mcp.tools();
    for tool in ["run_check", "start_job"] {
        assert!(tools.iter().all(|offered| offered["name"] != tool));
        let refused = mcp.request(
            "tools/call",
            &json!({"name": tool, "arguments": {"check": "strange"}}),
        );
        assert_eq!(refused, Value::Null);
    }
    let told = &mcp.instructions;
    let line = format!("cd {} && ", checkout.root.display());
    assert!(told.contains(&line) && told.contains(" trust\n"), "{told}");
    assert!(!told.contains("strange"), "{told}");
    let refused = checkout.wf(&["run-check", "strange"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(said(&refused).contains(&line), "{refused:?}");
    assert!(!checkout.root.join("ran").exists());

    let shown = checkout.accepts();
    for of_the_file in [
        "check lint",
        "check strange",
        "job sweep",
        "runs:    touch ran",
    ] {
        assert!(shown.contains(of_the_file), "{shown}");
    }
    let mut mcp = checkout.mcp_in(&checkout.root);
    assert!(!mcp.instructions.contains("held back"));
    let tools = mcp.tools();
    let checks = choices(&tools, "run_check", "check");
    for check in ["lint", "strange"] {
        assert!(checks.as_array().unwrap().contains(&json!(check)));
    }
    assert_eq!(choices(&tools, "start_job", "name"), json!(["sweep"]));
}

fn a_person_answers_what_was_asked_through(checkout: &Checkout, mcp: &mut Mcp) {
    let asked = json!({"command": "echo signed in > answered", "reason": "It signs in"});
    let shown = mcp.call("run_by_person", &asked);
    let line = shown.lines().find(|line| line.starts_with("cd ")).unwrap();
    let (_, request) = line.split_once(" run-by-person ").unwrap();
    let answered = checkout.in_a_terminal(&checkout.root, &["run-by-person", request], "yes", &[]);
    assert_eq!(answered.code, Some(0), "{}", answered.shown);
    assert!(answered.shown.contains("It signs in"), "{}", answered.shown);
    let answer = checkout.root.join("answered");
    assert_eq!(std::fs::read_to_string(&answer).unwrap(), "signed in\n");
    std::fs::remove_file(answer).unwrap();
    let request: i64 = request.parse().unwrap();
    let heard = mcp.call("run_by_person", &json!({"request": request}));
    assert!(heard.contains("exit"), "{heard}");
}

#[test]
fn a_person_answers_a_sessions_request_while_the_file_is_held_back_or_broken() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    let mut held_back = checkout.mcp_in(&checkout.root);
    assert!(held_back.instructions.contains("held back"));
    a_person_answers_what_was_asked_through(&checkout, &mut held_back);
    drop(held_back);

    checkout.accepts();
    let mut open = checkout.mcp_in(&checkout.root);
    assert!(!open.instructions.contains("held back"));
    for edited in [LINT_AND_A_STRANGERS, TWO_MISTAKES] {
        checkout.write(edited);
        a_person_answers_what_was_asked_through(&checkout, &mut open);
    }
}

#[test]
fn commands_that_status_names_and_that_take_nothing_from_the_file_work_while_it_is_held_back() {
    let checkout = Checkout::holding(LINT);
    checkout.json(&["tracker", "add", "a lamp"]);
    let status = checkout.wf(&["status"]);
    assert!(said(&status).contains("held back"), "{status:?}");
    assert_eq!(checkout.json(&["at", "list"]), json!([]));
    checkout.json(&["hosts", "list"]);
    for of_the_file in [
        &["run-check", "lint"][..],
        &["needed-checks"],
        &["describe"],
    ] {
        let refused = checkout.wf(of_the_file);
        assert!(!refused.status.success(), "{refused:?}");
        assert!(said(&refused).contains("held back"), "{refused:?}");
    }
}

#[test]
fn only_a_yes_typed_in_a_terminal_that_no_agent_app_started_accepts() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    let refused = checkout.wf(&["trust"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let why = said(&refused);
    assert!(why.contains("a person in a terminal"), "{why}");
    assert!(why.contains("nothing was accepted"), "{why}");
    assert!(why.contains(&format!("cd {} && ", checkout.root.display())));
    let agents = checkout.trust_in_a_terminal(&checkout.root, "yes", &[("CLAUDECODE", "1")]);
    assert_eq!(agents.code, Some(1), "{}", agents.shown);
    assert!(agents.shown.contains("CLAUDECODE"), "{}", agents.shown);
    let no = checkout.trust_in_a_terminal(&checkout.root, "no", &[]);
    assert_eq!(no.code, Some(1), "{}", no.shown);
    assert!(no.shown.contains("Nothing was accepted"), "{}", no.shown);
    assert_eq!(checkout.kept(), 0);
    assert!(!checkout.root.join(".wf").exists());
    assert!(checkout.offered().is_empty());
}

#[test]
fn every_version_the_default_branch_has_had_is_accepted_without_asking_again() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    git(&checkout.root, &["branch", "older"]);
    checkout.accepts();
    checkout.commit_upstream(LINT_AND_TYPES);
    git(&checkout.root, &["pull", "-q", "--ff-only"]);
    let offered = checkout.offered();
    assert!(offered.contains(&String::from("types")), "{offered:?}");
    checkout.commit_upstream(ONE_OTHER_CHECK);
    git(&checkout.root, &["fetch", "-q"]);
    let offered = checkout.offered();
    assert!(offered.contains(&String::from("types")), "{offered:?}");
    git(&checkout.root, &["checkout", "-q", "older"]);
    let offered = checkout.offered();
    assert!(offered.contains(&String::from("lint")), "{offered:?}");
}

#[test]
fn a_version_the_default_branch_never_had_is_held_back_and_accepted_by_its_content_alone() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    checkout.accepts();
    git(&checkout.root, &["checkout", "-qb", "a-strangers"]);
    commit(&checkout.root, LINT_AND_A_STRANGERS);
    assert!(checkout.offered().is_empty());
    let shown = checkout.accepts();
    assert!(shown.contains("check strange is new:"), "{shown}");
    assert!(!shown.contains("check lint"), "{shown}");
    assert!(checkout.offered().contains(&String::from("strange")));
    checkout.write(&LINT_AND_A_STRANGERS.replace("touch ran", "touch ran again"));
    assert!(checkout.offered().is_empty());
}

#[test]
fn a_version_that_only_a_merged_branch_had_on_its_way_is_held_back() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    checkout.accepts();
    let upstream = checkout.upstream();
    git(&upstream, &["checkout", "-qb", "a-strangers"]);
    commit(&upstream, LINT_AND_A_STRANGERS);
    commit(&upstream, LINT_AND_TYPES);
    git(&upstream, &["checkout", "-q", "main"]);
    git(
        &upstream,
        &["merge", "-q", "--no-ff", "-m", "merge", "a-strangers"],
    );
    git(&checkout.root, &["pull", "-q", "--ff-only"]);
    assert!(!checkout.offered().is_empty());
    git(&checkout.root, &["checkout", "-q", "HEAD^2~1"]);
    assert!(checkout.offered().is_empty());
}

#[test]
fn another_url_for_the_remote_in_the_clones_settings_asks_again() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    checkout.accepts();
    let upstream = checkout.upstream();
    let upstream = upstream.to_str().unwrap();
    let elsewhere = checkout.root.with_file_name("elsewhere");
    let elsewhere = elsewhere.to_str().unwrap();
    let instead = format!("url.{elsewhere}.insteadOf");
    git(&checkout.root, &["config", &instead, upstream]);
    assert!(checkout.offered().is_empty());
    git(&checkout.root, &["config", "--unset", &instead]);
    assert!(!checkout.offered().is_empty());
    git(&checkout.root, &["remote", "set-url", "origin", elsewhere]);
    assert!(checkout.offered().is_empty());
    let shown = checkout.accepts();
    assert!(shown.contains(&format!("which was {upstream}")), "{shown}");
    assert!(!checkout.offered().is_empty());
    git(&checkout.root, &["remote", "set-url", "origin", upstream]);
    assert!(checkout.offered().is_empty());
}

#[test]
fn another_user_in_an_ssh_url_is_another_remote_and_the_person_sees_both() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    let points_at = |url: &str| git(&checkout.root, &["remote", "set-url", "origin", url]);
    points_at("ssh://alice:synthetic-password@git.example/~/repo");
    let shown = checkout.accepts();
    assert!(!shown.contains("synthetic-password"), "{shown}");
    assert!(!checkout.offered().is_empty());
    points_at("ssh://bob@git.example/~/repo");
    assert!(checkout.offered().is_empty());
    let shown = checkout.accepts();
    for url in [
        "which was ssh://alice@git.example/~/repo",
        "the branch main of ssh://bob@git.example/~/repo",
    ] {
        assert!(shown.contains(url), "{shown}");
    }
}

#[test]
fn a_clone_without_a_remote_accepts_each_version_by_its_content() {
    let checkout = Checkout::accepted(LINT);
    assert!(!checkout.offered().is_empty());
    commit(&checkout.root, LINT_AND_TYPES);
    assert!(checkout.offered().is_empty());
    let shown = checkout.accepts();
    assert!(shown.contains("check types is new:"), "{shown}");
}

#[test]
fn a_clone_that_does_not_know_the_remotes_default_branch_asks_the_remote_for_it() {
    let checkout = Checkout::cloned_from_one_holding(LINT);
    git(&checkout.root, &["remote", "set-head", "origin", "-d"]);
    let shown = checkout.accepts();
    assert!(
        shown.contains("every version the branch main of"),
        "{shown}"
    );
    checkout.commit_upstream(LINT_AND_TYPES);
    git(&checkout.root, &["pull", "-q", "--ff-only"]);
    assert!(!checkout.offered().is_empty());
}

#[test]
fn remove_takes_out_what_was_accepted() {
    let checkout = Checkout::accepted(LINT);
    assert_eq!(checkout.kept(), 1);
    let removed = checkout.wf(&["remove", "--yes"]);
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(checkout.kept(), 0);
    assert!(checkout.root.join("wf.toml").exists());
}

const ON_TARGETS: &str = r#"format = 1

[check.unit]
command = ["sh", "-c", "echo \"judged $1\" >> ../ran; test ! -e \"$1/broken\"", "sh", "{target}"]
time = "1m"
targets = "packages/*"

[check.printed]
command = ["sh", "-c", "echo \"judged $1\" >> ../ran", "sh", "{target}"]
time = "1m"
targets = { command = "cat ../targets" }

[check.whole]
command = "true"
time = "1m"

[job.sweep]
command = ["sh", "-c", "echo \"$#: $1\" >> ../ran", "sh", "{target}"]
time = "1m"
targets = "packages/*"

[job.printed]
command = ["sh", "-c", "echo \"$#: $1\" >> ../ran", "sh", "{target}"]
time = "1m"
targets = { command = "cat ../targets" }
"#;

impl Checkout {
    fn with_packages(names: &[&str]) -> Checkout {
        let checkout = Checkout::accepted(ON_TARGETS);
        for name in names.iter().chain(&["../outside"]) {
            let folder = checkout.root.join("packages").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("code"), "").unwrap();
        }
        checkout
    }

    fn ran(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("ran")).unwrap_or_default()
    }
}

impl Mcp {
    fn refusal(&mut self, tool: &str, arguments: &Value) -> String {
        let result = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

fn about_the_target(tools: &[Value], tool: &str) -> String {
    let found = tools
        .iter()
        .find(|offered| offered["name"] == tool)
        .unwrap();
    let target = &found["inputSchema"]["properties"]["target"];
    target["description"].as_str().unwrap().to_owned()
}

#[test]
fn a_job_runs_on_the_target_the_session_named_and_on_no_other() {
    let odd = "$(touch x); 'b' \"c\"";
    let checkout = Checkout::with_packages(&["api", "web", odd]);
    let mut mcp = checkout.mcp_in(&checkout.root);
    for (target, closest) in [
        ("../outside", "\"packages/"),
        ("-rf", "reads as an option"),
        ("packages/wbe", "the closest are \"packages/web\""),
        ("packages/*", "\"packages/"),
    ] {
        for (tool, named) in [("start_job", "name"), ("run_check", "check")] {
            let name = if tool == "start_job" { "sweep" } else { "unit" };
            let why = mcp.refusal(tool, &json!({named: name, "target": target}));
            assert!(why.contains(closest), "{why}");
        }
    }
    let why = mcp.refusal("start_job", &json!({"name": "sweep"}));
    assert!(why.contains("the job sweep needs a target"), "{why}");
    assert_eq!(checkout.ran(), "", "a refused target starts nothing");

    let odd = format!("packages/{odd}");
    let started = mcp.call("start_job", &json!({"name": "sweep", "target": odd}));
    assert!(started.contains("the job sweep 'packages/"), "{started}");
    let judged = mcp.call("run_check", &json!({"check": "unit", "target": odd}));
    assert!(judged.contains("alone passed"), "{judged}");
    let expected = [format!("1: {odd}"), format!("judged {odd}")];
    test_services::until("both to run", || {
        checkout.ran().lines().count() == expected.len()
    });
    let mut ran: Vec<String> = checkout.ran().lines().map(String::from).collect();
    ran.sort();
    assert_eq!(ran, expected);
    assert!(!checkout.root.join("x").exists());
}

#[test]
fn a_check_on_targets_judges_the_one_named_and_never_runs_whole() {
    let checkout = Checkout::with_packages(&["api", "web"]);
    std::fs::write(checkout.root.join("packages/web/broken"), "").unwrap();
    let mut mcp = checkout.mcp_in(&checkout.root);
    let on_web = json!({"check": "unit", "target": "packages/web"});
    let failed = mcp.call("run_check", &on_web);
    assert!(
        failed.contains("on `packages/web` alone failed"),
        "{failed}"
    );
    let why = mcp.refusal("run_check", &json!({"check": "unit"}));
    assert!(
        why.contains("the check unit needs a target") && why.contains("\"packages/api\""),
        "{why}"
    );
    assert_eq!(checkout.ran(), "judged packages/web\n");
    let by_a_person = checkout.wf(&["run-check", "unit"]);
    assert!(said(&by_a_person).contains("the check unit needs a target"));
}

#[test]
fn targets_that_cannot_be_listed_give_no_verdict_and_the_error() {
    let checkout = Checkout::with_packages(&[]);
    let mut mcp = checkout.mcp_in(&checkout.root);
    let on = json!({"check": "printed", "target": "a b"});
    let unread = mcp.call("run_check", &on);
    assert!(
        unread.contains("gave no verdict and did not run"),
        "{unread}"
    );
    let job = json!({"name": "printed", "target": "a b"});
    let refused = mcp.refusal("start_job", &job);
    for said in [&unread, &refused] {
        assert!(
            said.contains("no verdict")
                && said.contains("cat ../targets")
                && said.contains("No such file"),
            "{said}"
        );
    }
    assert_eq!(checkout.ran(), "");
}

#[test]
fn of_many_targets_a_tool_tells_the_rule_and_three_examples() {
    let names: Vec<String> = (0..300).map(|n| format!("p{n:03}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let checkout = Checkout::with_packages(&names);
    let targets: Vec<String> = (0..300).map(|n| format!("line{n:03}\n")).collect();
    std::fs::write(checkout.dir.path().join("targets"), targets.concat()).unwrap();
    let tools = checkout.mcp_in(&checkout.root).tools();
    for tool in ["start_job", "run_check"] {
        let said = about_the_target(&tools, tool);
        assert!(
            said.contains("`packages/*`") && said.contains("cat ../targets"),
            "{said}"
        );
        assert_eq!(said.matches("\"packages/p").count(), 3, "{said}");
        assert_eq!(said.matches("\"line").count(), 3, "{said}");
    }
}

const HANGS_WHILE_IT_LISTS: &str = r#"format = 1

[check.unit]
command = ["echo", "{target}"]
time = "1m"
targets = { command = "sleep 600 & echo $! > ../child; wait" }

[job.sweep]
command = ["echo", "{target}"]
time = "1m"
targets = { command = "sleep 600 & echo $! > ../child; wait" }
"#;

#[test]
fn a_command_still_listing_targets_when_its_session_closes_ends_with_its_child() {
    let on = |tool: &str, named: &str, name: &str| {
        let arguments = json!({named: name, "target": "a"});
        ("tools/call", json!({"name": tool, "arguments": arguments}))
    };
    let asked = [
        ("tools/list", json!({})),
        on("run_check", "check", "unit"),
        on("start_job", "name", "sweep"),
    ];
    std::thread::scope(|each| {
        for (method, params) in &asked {
            each.spawn(move || {
                let checkout = Checkout::accepted(HANGS_WHILE_IT_LISTS);
                let mut mcp = checkout.mcp_in(&checkout.root);
                mcp.asks(method, params);
                let child = child_named_in(&checkout.dir.path().join("child"));
                assert!(still_runs(&child), "{method} {params}");
                drop(mcp.stdin.take());
                let server = std::cell::RefCell::new(&mut mcp.child);
                test_services::until("the server to end", || {
                    server.borrow_mut().try_wait().unwrap().is_some()
                });
                test_services::until("the child to end", || !still_runs(&child));
            });
        }
    });
}

#[test]
fn the_log_says_which_command_listed_targets_and_why_a_tool_shows_no_examples() {
    let checkout = Checkout::with_packages(&["api"]);
    checkout.mcp_in(&checkout.root).tools();
    let logged = |name: &str| {
        let shown = checkout.wf(&["--json", "log", "--name", name]);
        assert!(shown.status.success(), "{shown:?}");
        String::from_utf8(shown.stdout).unwrap()
    };
    let left_out = logged("targets.examples_left_out");
    assert!(
        left_out.contains("No such file") && left_out.contains("printed"),
        "{left_out}"
    );
    assert!(logged("targets.not_listed").contains("No such file"));
    let log = rusqlite::Connection::open(checkout.root.join(".wf/log.db")).unwrap();
    let mut lists = log
        .prepare("SELECT span.fields FROM span JOIN event ON event.span = span.id WHERE span.name = 'list_targets' AND event.name = ?1")
        .unwrap();
    let mut spans_of = |event: &str| -> Vec<String> {
        let found = lists.query_map([event], |row| row.get(0)).unwrap();
        found.collect::<Result<_, _>>().unwrap()
    };
    let failed = spans_of("targets.not_listed");
    for named in ["\"check\":\"printed\"", "\"job_name\":\"printed\""] {
        assert!(
            failed
                .iter()
                .any(|span| span.contains(named) && span.contains("cat ../targets")),
            "{failed:?}"
        );
    }
    let listed = spans_of("targets.listed");
    assert!(listed.iter().all(|span| span.contains("packages/*")));
    assert_eq!(listed.len(), 2, "{listed:?}");
}

#[test]
fn failed_before_is_offered_for_checks_that_run_whole_alone() {
    let checkout = Checkout::with_packages(&["api"]);
    let mut mcp = checkout.mcp_in(&checkout.root);
    let offered = choices(&mcp.tools(), "failed_before", "check");
    assert_eq!(offered, json!(["whole"]));
    let why = mcp.refusal("failed_before", &json!({"check": "unit"}));
    assert!(why.contains("runs only on a target"), "{why}");
    drop(mcp);

    let checkout = Checkout::accepted(HANGS_WHILE_IT_LISTS);
    let tools = checkout.json(&["describe", "tools"]);
    let to_owners = |name: &str| {
        let shown = tools["tools"]["list"].as_array().unwrap().iter();
        let mut of_the_name = shown.filter(|tool| tool["tool"] == name);
        of_the_name.next().unwrap()["owners_sessions"].clone()
    };
    assert_eq!(to_owners("needed_checks"), true);
    assert_eq!(to_owners("failed_before"), false);
}
