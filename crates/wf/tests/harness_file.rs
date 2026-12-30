#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

use serde_json::{Value, json};
use test_services::{Shown, command_in_world, in_a_terminal, until_the_digest_of_can_be_kept};
use wait_timeout::ChildExt;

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

static HOLDS_THE_DIGEST_OF_WF: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness_file_cache");
    let aside = tempfile::tempdir().unwrap();
    let wf = Path::new(env!("CARGO_BIN_EXE_wf-without-guides"));
    until_the_digest_of_can_be_kept(wf).unwrap();
    let made = command_in_world(wf, aside.path())
        .args(["tracker", "add", "one"])
        .current_dir(aside.path())
        .env("WF_STATE_DIR", aside.path().join("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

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
        let mut command = self.command_in(folder, args);
        command.envs(set.iter().copied());
        in_a_terminal(command, typed).unwrap()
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

    fn break_github_settings(&self) {
        let config = self.dir.path().join("config/wf");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("github.toml"), "[wf]\nfactory = [").unwrap();
    }

    fn command_in(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command =
            command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path());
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
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_WF)
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("no-sessions-yet"));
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
            .env("PWD", folder)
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

#[test]
fn news_stops_waiting_when_the_reader_of_its_output_leaves() {
    let checkout = Checkout::accepted(LINT);
    wf::add_unit(&checkout.root.join(".wf"), "Paint", "", "unit").unwrap();
    let mut news = checkout
        .command_in(&checkout.root, &["news", "--json", "--wait", "1m"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if news
        .wait_timeout(Duration::from_millis(250))
        .unwrap()
        .is_some()
    {
        panic!(
            "news ended before its reader left: {:?}",
            news.wait_with_output().unwrap()
        );
    }
    drop(news.stdout.take());
    if news.wait_timeout(Duration::from_secs(6)).unwrap().is_none() {
        news.kill().unwrap();
        news.wait().unwrap();
        panic!("end news --wait when the last reader of stdout leaves");
    }
    let ended = news.wait_with_output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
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

    fn ends_with_its_log_written(mut self) {
        drop(self.stdin.take());
        let ended = self.child.wait_timeout(Duration::from_secs(60)).unwrap();
        let ended = ended.expect("the server to end once its input is closed");
        assert!(ended.success(), "{ended:?}");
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

#[test]
fn verify_reads_unaccepted_commands_without_a_home_or_a_service_and_runs_none() {
    let file = r#"format = 1
[check.style]
command = ["npm", "run", "lint"]
time = "1m"
for = ["package.json", "old/**"]
not_for = ["scratch/**"]
[job.ui]
command = "pnpm --filter web test"
time = "1m"
[check.piped]
command = ["sh", "-c", "touch ran | cat"]
time = "1m"
"#;
    let checkout = Checkout::holding(&[file, A_GUARD].concat());
    let top = &checkout.root;
    std::fs::write(
        top.join("package.json"),
        r#"{"scripts":{"lint:js":"touch ran"}}"#,
    )
    .unwrap();
    git(top, &["add", "package.json"]);
    std::fs::create_dir(top.join("old")).unwrap();
    std::fs::write(top.join("old/untracked"), "").unwrap();
    let ran = checkout
        .command_in(&top.join("old"), &["verify"])
        .env_remove("HOME")
        .env_remove(test_services::RUNTIME_DIR_ENV)
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told = String::from_utf8(ran.stdout).unwrap();
    let lines: Vec<_> = told.lines().collect();
    assert_eq!(lines.len(), 6, "{told}");
    for (where_, what) in [
        ("wf.toml:3: check.style", "lint:js"),
        ("wf.toml:5: check.style.for", "old/**"),
        ("wf.toml:6: check.style.not_for", "scratch/**"),
        ("wf.toml:8: job.ui", "web"),
        ("wf.toml:19: guard.instead.job", "sweep"),
    ] {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(where_) && line.contains(what)),
            "missing {where_} {what} in {told}"
        );
    }
    assert_eq!(lines.last(), Some(&"1 not judged"));
    assert_eq!(checkout.kept(), 0);
    for path in [".wf", "ran", "old/ran", "old/.wf"] {
        assert!(!top.join(path).exists(), "verify created {path}");
    }
}

#[test]
fn verify_checks_free_text_at_the_instead_line_against_names_in_the_held_back_file() {
    let file = r#"format = 1
[check.style]
command = "make tidy"
time = "1m"
[job.build]
command = "make build"
time = "1m"
[[guard]]
name = "heavy"
commands = ["make"]
answer = "warn"
reason = "It takes too much."
instead = "Call run_check with check gone. Use run_check with style or start_job with build."
"#;
    let checkout = Checkout::holding(file);
    std::fs::write(
        checkout.root.join("Makefile"),
        "tidy:\n\ttrue\nbuild:\n\ttrue\n",
    )
    .unwrap();
    let ran = checkout.wf(&["verify"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        "wf.toml:13: guard heavy: no check named \"gone\". Name a check this factory offers.\n"
    );
}

#[test]
fn verify_counts_an_opaque_command_even_when_every_reference_it_can_read_exists() {
    let file = r#"format = 1
[check.style]
command = "make style"
time = "1m"
for = ["Makefile"]
[job.sweep]
command = "touch ran | cat"
time = "1m"
"#;
    let checkout = Checkout::accepted(&[file, A_GUARD].concat());
    std::fs::write(checkout.root.join("Makefile"), "style:\n\ttouch ran\n").unwrap();
    git(&checkout.root, &["add", "Makefile"]);
    let ran = checkout.wf(&["verify"]);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(ran.stdout, b"1 not judged\n");
    assert_eq!(
        checkout.json(&["verify"]),
        json!({"findings": [], "not_judged": 1})
    );
    assert!(!checkout.root.join("ran").exists());
}

#[test]
fn verify_checks_the_tool_folder_and_lock_files_at_their_lines_before_an_install() {
    let checkout = Checkout::holding(
        r#"format = 1
tools = "scripts/tools"
[ready]
lock = "package-lock.json"
installed = "node_modules/.package-lock.json"
remedy = "sh install.sh"
[check.style]
command = "sh style.sh"
time = "1m"
[check.style.ready]
lock = "ui/package-lock.json"
installed = "ui/node_modules/.package-lock.json"
"#,
    );
    let top = &checkout.root;
    for path in ["install.sh", "style.sh"] {
        std::fs::write(top.join(path), "").unwrap();
    }
    let ran = checkout.wf(&["verify"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let told = String::from_utf8(ran.stdout).unwrap();
    assert_eq!(told.lines().count(), 3, "{told}");
    for (at, path) in [
        ("wf.toml:2: tools", "scripts/tools"),
        ("wf.toml:4: ready.lock", "package-lock.json"),
        ("wf.toml:11: check.style.ready.lock", "ui/package-lock.json"),
    ] {
        assert!(
            told.lines()
                .any(|line| line.starts_with(at) && line.contains(path)),
            "missing {at} {path} in {told}"
        );
    }
    std::fs::create_dir_all(top.join("scripts/tools")).unwrap();
    std::fs::create_dir(top.join("ui")).unwrap();
    for path in ["package-lock.json", "ui/package-lock.json"] {
        std::fs::write(top.join(path), "{}").unwrap();
    }
    assert_eq!(
        checkout.json(&["verify"]),
        json!({"findings": [], "not_judged": 0})
    );
}

#[test]
fn verify_checks_target_folders_and_the_commands_that_would_list_targets_or_prepare_a_check() {
    let checkout = Checkout::holding(
        r#"format = 1
[ready]
command = ["sh", "ready.sh"]
remedy = "make prepare"
[check.unit]
command = ["make", "{target}"]
time = "1m"
targets = "apps/*"
[check.other]
command = ["just", "{target}"]
time = "1m"
targets = { command = ["node", "list.js"] }
"#,
    );
    let findings = |checkout: &Checkout| {
        let ran = checkout.wf(&["--json", "verify"]);
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        let report: Value = serde_json::from_slice(&ran.stdout).unwrap();
        assert_eq!(report["not_judged"], 2, "{report}");
        report["findings"].as_array().unwrap().clone()
    };
    let missing = findings(&checkout);
    for (line, name) in [
        (3, "ready.sh"),
        (4, "prepare"),
        (8, "apps/*"),
        (12, "list.js"),
    ] {
        assert!(
            missing
                .iter()
                .filter_map(Value::as_str)
                .any(|message| message.starts_with(&format!("wf.toml:{line}:"))
                    && message.contains(name)),
            "{missing:?}"
        );
    }
    std::fs::create_dir_all(checkout.root.join("apps/one")).unwrap();
    std::fs::write(checkout.root.join("apps/one/index.js"), "").unwrap();
    git(&checkout.root, &["add", "apps"]);
    assert_eq!(findings(&checkout).len(), 3);
}

fn said(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn no_wf_these_tests_start_reads_its_whole_program_again_whatever_the_home_folder_keeps() {
    let checkout = Checkout::without_the_file();
    let mut command = checkout.command_in(&checkout.root, &["tracker", "add", "a lamp"]);
    let added = command.env("HOME", checkout.dir.path()).output().unwrap();
    assert!(added.status.success(), "{added:?}");
    let log = rusqlite::Connection::open(checkout.root.join(".wf/log.db")).unwrap();
    let count = |which: &str| -> i64 {
        let counted = format!("SELECT count(*) FROM event WHERE {which}");
        log.query_row(&counted, [], |row| row.get(0)).unwrap()
    };
    assert!(count("true") > 0);
    assert_eq!(
        count("name = 'build.hashed'"),
        0,
        "start wf through Checkout::command_in, which gives it the digest in HOLDS_THE_DIGEST_OF_WF: a wf that hashes itself at every start costs this file its time budget"
    );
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

    checkout.break_github_settings();
    let unknown = checkout.wf(&["run-check", "missing"]);
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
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
fn a_file_alone_on_a_machine_with_the_supervisor_needs_both_a_crate_and_systemd_to_run_lanes() {
    let checkout = Checkout::accepted(CHECKS_AND_JOBS);
    let config = checkout.dir.path().join("config");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    std::fs::write(
        config.join("wf/machine.toml"),
        "job_runner = \"supervisor\"\n",
    )
    .unwrap();
    let refused = checkout
        .command_in(&checkout.root, &["up", "--dry-run"])
        .env("XDG_CONFIG_HOME", config)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let why = said(&refused);
    assert!(
        why.contains("Rust crate") && why.contains("lanes and landers need Linux with systemd"),
        "{why}"
    );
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

fn add_submodule(top: &Path) -> PathBuf {
    let source = tempfile::tempdir().unwrap();
    git(source.path(), &["init", "-q"]);
    git(source.path(), &["commit", "-qm", "seed", "--allow-empty"]);
    git(
        top,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source.path().to_str().unwrap(),
            "vendor/a module",
        ],
    );
    top.join("vendor/a module")
}

const AT_TOP: &str = "format = 1\n[check.here]\ncommand = \"test -f marker\"\ntime = \"1m\"\n";

#[test]
fn a_submodule_uses_the_nearest_harness_and_runs_its_checks_at_that_top() {
    let checkout = Checkout::accepted(AT_TOP);
    let outer = &checkout.root;
    let middle = add_submodule(outer);
    let inner = add_submodule(&middle);
    let below = inner.join("below");
    std::fs::create_dir(&below).unwrap();
    std::fs::write(outer.join("marker"), "").unwrap();
    for from in [&outer.join("vendor"), &middle, &below] {
        let mut mcp = checkout.mcp_in(from);
        assert!(
            mcp.instructions.contains(outer.to_str().unwrap()),
            "{}",
            mcp.instructions
        );
        let checks = choices(&mcp.tools(), "run_check", "check");
        assert!(
            checks.as_array().unwrap().contains(&json!("here")),
            "{checks}"
        );
        if from == &below {
            let passed = mcp.call("run_check", &json!({"check": "here"}));
            assert!(passed.contains("passed"), "{passed}");
        }
    }
    assert!(!inner.join(".wf").exists());
    assert!(!middle.join(".wf").exists());
    std::fs::write(middle.join("wf.toml"), ONE_OTHER_CHECK).unwrap();
    checkout.accepts_in(&middle);
    for from in [&middle, &below] {
        let mut mcp = checkout.mcp_in(from);
        let offered = choices(&mcp.tools(), "run_check", "check");
        let checks = offered.as_array().unwrap();
        assert!(
            checks.contains(&json!("of-the-tree")) && !checks.contains(&json!("here")),
            "{checks:?}"
        );
        assert!(
            mcp.instructions.contains(middle.to_str().unwrap()),
            "{}",
            mcp.instructions
        );
    }
    assert!(middle.join(".wf/log.db").exists());
    assert!(!inner.join(".wf").exists());
}

#[test]
fn a_symlink_in_pwd_at_the_submodules_top_still_finds_the_outer_check() {
    let checkout = Checkout::accepted(AT_TOP);
    let inner = add_submodule(&checkout.root);
    let parent = checkout.root.parent().unwrap();
    let link = parent.join("link");
    std::os::unix::fs::symlink(parent, &link).unwrap();
    let from = link.join(inner.strip_prefix(parent).unwrap());
    let mut mcp = checkout.mcp_in(&from);
    assert!(
        mcp.instructions.contains(checkout.root.to_str().unwrap()),
        "use the physical checkout path to find the superproject: {}",
        mcp.instructions
    );
    let checks = choices(&mcp.tools(), "run_check", "check");
    assert!(
        checks.as_array().unwrap().contains(&json!("here")),
        "{checks}"
    );
    assert!(!inner.join(".wf").exists());
}

#[test]
fn the_superprojects_linked_tree_supplies_the_check_and_its_main_checkout_the_state() {
    let checkout = Checkout::holding(LINT);
    commit(&checkout.root, LINT);
    git(&checkout.root, &["worktree", "add", "-q", "../tree"]);
    let tree = checkout.root.with_file_name("tree");
    std::fs::write(tree.join("wf.toml"), AT_TOP).unwrap();
    std::fs::write(tree.join("marker"), "").unwrap();
    let inner = add_submodule(&tree);
    checkout.accepts_in(&tree);
    let ran = checkout
        .command_in(&inner, &["run-check", "here"])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(!inner.join(".wf").exists());
    assert!(!tree.join(".wf").exists());
    assert!(
        !checkout
            .json(&["job", "list"])
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn plain_wf_uses_the_state_of_the_installed_factory_around_a_submodule() {
    let checkout = Checkout::without_the_file();
    let inner = add_submodule(&checkout.root);
    let factory = wf::Install::new("factory", "tools/Cargo.toml", "factory").unwrap();
    checkout.put("tools/Cargo.toml", "");
    factory.write_mcp_json(&checkout.root).unwrap();
    let ran = checkout
        .command_in(&inner, &["tracker", "add", "a lamp"])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(!inner.join(".wf").exists());
    assert!(checkout.root.join(".wf/log.db").exists());
}

#[test]
fn a_missing_harness_names_each_checkout_but_an_independent_clone_does_not_look_outside() {
    let checkout = Checkout::without_the_file();
    let inner = add_submodule(&checkout.root);
    let ran = checkout.command_in(&inner, &["mcp"]).output().unwrap();
    assert!(!ran.status.success());
    let why = said(&ran);
    assert!(
        why.contains(inner.to_str().unwrap())
            && why.matches(checkout.root.to_str().unwrap()).count() == 2,
        "{why}"
    );
    checkout.write(LINT);
    let independent = checkout.root.join("other");
    git(&checkout.root, &["init", "-q", "other"]);
    let ran = checkout
        .command_in(&independent, &["mcp"])
        .output()
        .unwrap();
    assert!(!ran.status.success(), "{ran:?}");
    assert!(said(&ran).contains("unrecognized subcommand"));
}

const DECLARED: &str = "description = \"Say a word\"\ntime = \"20s\"\n";
const WORD: &str = "input.word]\ntype = \"string\"\ndescription = \"The word\"\n";
const SAYS: &str = "#!/bin/sh\nprintf '%s|' \"$INPUT_WORD\"; cat; pwd\n";

impl Checkout {
    fn put(&self, path: &str, text: &str) {
        let file = self.root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        if text.starts_with("#!") {
            os::write_program(file, text).unwrap();
        } else {
            std::fs::write(file, text).unwrap();
        }
    }

    fn with_tools(tools: &str) -> Checkout {
        let checkout = Checkout::accepted(&format!("format = 1\ntools = \"lookups\"\n{tools}"));
        checkout.put("lookups/say.toml", &format!("{DECLARED}[{WORD}"));
        checkout.put("lookups/say.sh", SAYS);
        checkout
    }

    fn try_tools(&self, args: &[&str]) -> (Option<i32>, String) {
        let ran = self.wf(&[&["try-tools"], args].concat());
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.code(), String::from_utf8(said).unwrap())
    }
}

fn in_the_file(name: &str, command: &str, more: &str) -> String {
    format!("\n[tool.{name}]\ncommand = {command}\n{DECLARED}{more}\n[tool.{name}.{WORD}")
}

fn names(tools: &[Value]) -> Vec<&str> {
    let names = tools.iter().map(|tool| tool["name"].as_str().unwrap());
    names.collect()
}

#[test]
fn harness_anything_gives_a_working_lookup_even_when_no_check_can_judge_the_work() {
    let checkout = Checkout::without_the_file();
    let answer = checkout.json(&["harness-anything"]);
    let example = answer["skill"]
        .as_str()
        .and_then(|skill| skill.split_once("```toml\n"))
        .and_then(|(_, rest)| rest.split_once("\n```"))
        .expect("show a complete wf.toml for a lookup in Harness Anything")
        .0;
    assert!(
        harness_file::HarnessFile::parse(example)
            .unwrap()
            .checks
            .is_empty(),
        "show how a lookup alone can help someone judge the work"
    );
    checkout.write(example);
    checkout.put(
        "tools/sign",
        "#!/bin/sh\nif test \"$1\" = --id=track; then echo 'es: Vía'; else echo 'Unknown sign' >&2; exit 1; fi\n",
    );
    checkout.accepts();
    let (code, said) = checkout.try_tools(&["--require-examples"]);
    assert!(
        code == Some(0) && said.contains("2 passed, 0 failed"),
        "show a working lookup and a refusal in Harness Anything: {said}"
    );
    let mut mcp = checkout.mcp_in(&checkout.root);
    assert_eq!(mcp.call("sign", &json!({"id": "track"})), "es: Vía\n");
}

#[test]
fn a_tool_of_the_file_is_the_tool_its_script_has_with_a_declaration_beside_it() {
    let tools = [
        in_the_file("words", "[\"lookups/say.sh\"]", ""),
        in_the_file("by_a_program", "[\"sh\", \"lookups/say.sh\"]", ""),
        in_the_file("by_a_shell", "\"cat | lookups/say.sh\"", ""),
    ];
    let checkout = Checkout::with_tools(&tools.concat());
    let below = checkout.root.join("below");
    std::fs::create_dir(&below).unwrap();
    let mut mcp = checkout.mcp_in(&below);
    let listed = mcp.tools();
    let one = |name: &str| {
        let mut tool = listed.iter().find(|tool| tool["name"] == name).cloned();
        let tool = tool
            .as_mut()
            .unwrap_or_else(|| panic!("{name}: {listed:?}"));
        tool.as_object_mut().unwrap().remove("name");
        tool.take()
    };
    let word = "a \"b\" 'c'\n$(touch x) `touch x`; touch x";
    let given = json!({ "word": word });
    let beside = mcp.call("say", &given);
    assert_eq!(
        beside,
        format!("{word}|{given}{}\n", checkout.root.display())
    );
    for name in ["words", "by_a_program", "by_a_shell"] {
        assert_eq!(one(name), one("say"));
        assert_eq!(mcp.call(name, &given), beside, "{name}");
        let wrong = json!({"name": name, "arguments": {"word": 3}});
        let refused = mcp.request("tools/call", &wrong);
        assert_eq!(refused["isError"], true, "{refused}");
    }
    for folder in [&checkout.root, &below, &checkout.root.join("lookups")] {
        assert!(!folder.join("x").exists());
    }
}

#[test]
fn a_mistake_in_a_tool_is_told_with_its_place_and_the_others_are_served() {
    let tools = [
        in_the_file("good", "\"lookups/say.sh\"", ""),
        in_the_file("slow", "\"true\"", "").replace("20s", "20"),
        in_the_file("unquoted", "\"true\"", "size = 4K\n"),
        in_the_file("unknown", "\"true\"", "sise = \"4K\"\n"),
        in_the_file("typed", "\"true\"", "").replace("\"string\"", "\"text\""),
        String::from("\n[tool.mute]\ncommand = \"true\"\ntime = \"1s\"\n"),
        in_the_file("submit", "\"true\"", ""),
        in_the_file("say", "\"true\"", ""),
    ];
    let checkout = Checkout::with_tools(&tools.concat());
    checkout.put("lookups/broken.toml", "description = \"a\"\ntime 1\n");
    let file = std::fs::read_to_string(checkout.root.join("wf.toml")).unwrap();
    let line = |header: &str, below: usize| {
        let at = file.lines().position(|line| line == header).unwrap();
        at + 1 + below
    };
    let mut mcp = checkout.mcp_in(&checkout.root);
    let served = mcp.tools();
    let served = names(&served);
    assert!(served.contains(&"good"), "{served:?}");
    for left_out in [
        "slow", "unquoted", "unknown", "typed", "mute", "say", "broken",
    ] {
        assert!(!served.contains(&left_out), "{left_out}: {served:?}");
    }
    assert_eq!(
        mcp.call("good", &json!({"word": "a"})).split('|').next(),
        Some("a")
    );
    let (code, said) = checkout.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    for (line, wrong) in [
        (
            line("[tool.slow]", 3),
            "tool.slow: time = \"20\" is no time limit",
        ),
        (line("[tool.unquoted]", 4), "tool.unquoted.size: "),
        (
            line("[tool.unknown]", 4),
            "tool.unknown: unknown field `sise`",
        ),
        (
            line("[tool.typed.input.word]", 1),
            "tool.typed: unknown variant `text`",
        ),
        (line("[tool.mute]", 0), "tool.mute: it has no description"),
        (
            line("[tool.submit]", 0),
            "tool.submit: the factory tool \"submit\" has the name of a harness tool",
        ),
        (
            line("[tool.say]", 0),
            "tool.say: lookups/say.toml declares a tool of this name too",
        ),
    ] {
        let expected = format!("cannot be used: wf.toml:{line}: {wrong}");
        assert!(said.contains(&expected), "no {expected} in\n{said}");
    }
    assert!(said.contains("lookups/broken.toml: line 2: "), "{said}");
    let told = mcp.request("initialize", &json!({"protocolVersion": "2025-06-18"}));
    let told = told["instructions"].as_str().unwrap();
    assert!(
        told.contains(&format!("wf.toml:{}: tool.slow: ", line("[tool.slow]", 3))),
        "{told}"
    );
}

#[test]
fn an_example_of_a_tool_in_the_file_runs_with_its_script_in_a_copy_of_its_folder() {
    let example = |name: &str| {
        format!(
            "\n[[tool.{name}.example]]\ninput = {{ word = \"a\" }}\ncontains = \"a lamp\"\nfolder = \"lamps\"\n"
        )
    };
    let tools: String = [
        ("words", "[\"sh\", \"bin/show\", \"notes\"]"),
        ("by_a_shell", "\"true && 'bin/show' notes\""),
        ("piped", "\"bin/show notes|cat\""),
        ("substituted", "'echo \"$(bin/show notes)\"'"),
    ]
    .map(|(name, command)| in_the_file(name, command, "") + &example(name))
    .concat();
    let checkout = Checkout::with_tools(&tools);
    checkout.put("bin/show", "#!/bin/sh\ncat \"$1\"\n");
    checkout.put("notes", "a lamp\n");
    checkout.put("lamps/other", "nothing\n");
    let (code, said) = checkout.try_tools(&["words", "by_a_shell", "piped", "substituted"]);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("0 passed, 4 failed"), "{said}");
    checkout.put("lamps/notes", "a lamp\n");
    checkout.put("notes", "a moth\n");
    let (code, said) = checkout.try_tools(&["words", "by_a_shell", "piped", "substituted"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("4 passed, 0 failed"), "{said}");
}

#[test]
fn a_kept_answer_of_a_tool_in_the_file_is_made_again_once_its_script_changes() {
    let checkout = Checkout::with_tools(&in_the_file(
        "shows",
        "[\"sh\", \"bin/show\"]",
        "reads = [\"notes\"]\n",
    ));
    checkout.put("notes", "a lamp\n");
    checkout.put("bin/show", "#!/bin/sh\necho one; cat notes\n");
    let mut mcp = checkout.mcp_in(&checkout.root);
    let mut call = || mcp.call("shows", &json!({"word": "a"}));
    assert_eq!(call(), "one\na lamp\n");
    let kept = call();
    assert!(
        kept.starts_with("one\na lamp\n") && kept.contains("wf answered from its cache"),
        "{kept}"
    );
    checkout.put("bin/show", "#!/bin/sh\necho two; cat notes\n");
    assert_eq!(call(), "two\na lamp\n");
    let file = std::fs::read_to_string(checkout.root.join("wf.toml")).unwrap();
    checkout.write(&file.replace("bin/show\"]", "bin/show\", \"more\"]"));
    for _ in 0..2 {
        assert_eq!(call(), "two\na lamp\n");
    }
}

#[test]
fn a_kept_answer_is_made_again_however_the_command_names_its_script() {
    let checkout = Checkout::holding("");
    let in_full = checkout.root.join("bin/show");
    let commands = [
        ("piped", String::from("\"bin/show|cat\"")),
        ("then", String::from("\"bin/show;true\"")),
        ("redirected", String::from("\"bin/show 2>&1>/dev/stdout\"")),
        ("substituted", String::from("'echo \"$(bin/show)\"'")),
        ("in_backticks", String::from("\"echo `bin/show`\"")),
        ("moved", String::from("\"cd bin&&./show\"")),
        ("in_full", format!("[\"sh\", {in_full:?}]")),
        ("in_full_piped", format!("\"{}|cat\"", in_full.display())),
    ];
    let tools = commands
        .iter()
        .map(|(name, command)| in_the_file(name, command, "reads = [\"notes\"]\n"));
    checkout.write(&format!("format = 1\n{}", tools.collect::<String>()));
    checkout.accepts();
    checkout.put("notes", "a lamp\n");
    checkout.put("bin/show", "#!/bin/sh\necho one\n");
    let mut mcp = checkout.mcp_in(&checkout.root);
    let mut call = |name: &str| mcp.call(name, &json!({"word": "a"}));
    for (name, _) in &commands {
        assert_eq!(call(name), "one\n", "{name}");
        let kept = call(name);
        assert!(
            kept.contains("wf answered from its cache"),
            "{name}: {kept}"
        );
    }
    checkout.put("bin/show", "#!/bin/sh\necho two\n");
    for (name, _) in &commands {
        assert_eq!(call(name), "two\n", "{name}");
    }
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

#[test]
fn a_new_clone_offers_no_tool_of_the_file_until_a_person_was_shown_it_and_accepts() {
    let tool = in_the_file("words", "[\"sh\", \"lookups/say.sh\"]", "");
    let file = format!("format = 1\ntools = \"lookups\"\n{tool}");
    let checkout = Checkout::cloned_from_one_holding(&file);
    checkout.put("lookups/say.toml", &format!("{DECLARED}[{WORD}"));
    checkout.put("lookups/say.sh", SAYS);
    let offers = |name: &str| {
        let tools = checkout.mcp_in(&checkout.root).tools();
        names(&tools).contains(&name)
    };
    assert!(!offers("words") && !offers("say"));
    let (_, refused) = checkout.try_tools(&[]);
    assert!(refused.contains("held back"), "{refused}");
    let shown = checkout.accepts();
    for of_the_file in [
        "tool words\n  runs:    sh lookups/say.sh",
        "tools lookups\n",
    ] {
        assert!(shown.contains(of_the_file), "{shown}");
    }
    assert!(offers("words") && offers("say"));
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

const WEB: &str = "format = 1

[ready]
lock = \"web.lock\"
installed = \"packages/web.lock\"
remedy = \"install\"

[check.types]
command = \"test -e packages/web.lock\"
time = \"1m\"
for = [
  \"web/**\",
  \"srx/**\",
]
not_for = [\"**/*.md\"]

[check.links]
command = \"true\"
time = \"1m\"
for = [\"**/*.md\"]
ready = false

[job.install]
command = \"mkdir -p packages && cp web.lock packages/\"
time = \"1m\"
";

fn a_web_repository() -> Checkout {
    let checkout = Checkout::accepted(WEB);
    std::fs::write(checkout.root.join(".gitignore"), "packages\n.wf\n").unwrap();
    std::fs::write(checkout.root.join("web.lock"), "one\n").unwrap();
    let web = checkout.root.join("web");
    std::fs::create_dir(&web).unwrap();
    std::fs::write(web.join("a.ts"), "").unwrap();
    std::fs::write(web.join("a.md"), "").unwrap();
    git(&checkout.root, &["add", "-A"]);
    git(&checkout.root, &["commit", "-qm", "first"]);
    git(&checkout.root, &["checkout", "-qb", "work"]);
    checkout
}

#[test]
fn a_change_calls_for_the_checks_whose_globs_it_matches() {
    let checkout = a_web_repository();
    checkout.json(&["tracker", "add", "a lamp"]);
    let called_for = || {
        let needed = checkout.json(&["needed-checks"]);
        let checks = needed["checks"].as_array().unwrap().iter();
        checks
            .map(|check| check["check"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    std::fs::write(checkout.root.join("web/a.md"), "changed").unwrap();
    assert_eq!(called_for(), ["links"]);
    std::fs::write(checkout.root.join("web/b.ts"), "new").unwrap();
    assert_eq!(called_for(), ["types", "links"]);
}

#[test]
fn status_names_a_glob_that_matches_no_tracked_file_with_its_line() {
    let checkout = a_web_repository();
    checkout.json(&["tracker", "add", "a lamp"]);
    std::fs::create_dir(checkout.root.join("srx")).unwrap();
    std::fs::write(checkout.root.join("srx/untracked"), "").unwrap();
    let status = checkout.json(&["status"]);
    assert_eq!(
        status["globs_of_no_file"],
        json!([{"file": "wf.toml", "line": 13, "key": "check.types.for", "glob": "srx/**"}])
    );
    let shown = String::from_utf8(checkout.wf(&["status"]).stdout).unwrap();
    assert!(
        shown.contains("wf.toml:13: check.types.for: \"srx/**\" matches no file that git tracks"),
        "{shown}"
    );
}

#[test]
fn a_check_waits_in_a_new_work_tree_for_what_the_lock_file_says_and_one_that_opts_out_does_not() {
    let checkout = a_web_repository();
    git(&checkout.root, &["worktree", "add", "-q", "../tree"]);
    let tree = checkout.root.with_file_name("tree");
    let mut mcp = checkout.mcp_in(&tree);
    let mut asks = |check: &str| mcp.call("run_check", &json!({"check": check, "restart": true}));
    let is_held = |said: &str| {
        said.contains("gave no verdict") && said.contains("start the job install with start_job")
    };
    let said = asks("types");
    assert!(is_held(&said), "{said}");
    let said = asks("links");
    assert!(said.contains("passed"), "{said}");

    let lock = tree.join("web.lock");
    std::fs::create_dir(tree.join("packages")).unwrap();
    std::fs::copy(&lock, tree.join("packages/web.lock")).unwrap();
    let touched = File::options().write(true).open(&lock).unwrap();
    let at = touched.metadata().unwrap().modified().unwrap();
    touched
        .set_modified(at + std::time::Duration::from_secs(3600))
        .unwrap();
    let said = asks("types");
    assert!(said.contains("passed"), "{said}");
    std::fs::write(&lock, "two\n").unwrap();
    let said = asks("types");
    assert!(is_held(&said), "{said}");
}

#[test]
fn a_remedy_that_is_no_job_and_no_command_stops_the_file_with_its_line() {
    let checkout = Checkout::holding(&WEB.replace("= \"install\"", "= \"instal\""));
    let refused = checkout.wf(&["status"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let why = said(&refused);
    assert!(why.contains("wf.toml:6: ready.remedy: "), "{why}");
    assert!(why.contains("write install"), "{why}");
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
                let server = RefCell::new(&mut mcp.child);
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
    let mut mcp = checkout.mcp_in(&checkout.root);
    let mut log = rusqlite::Connection::open(checkout.root.join(".wf/log.db")).unwrap();
    let log_held_up = log
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    mcp.tools();
    drop(log_held_up);
    mcp.ends_with_its_log_written();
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

const A_GUARD: &str = "\n[[guard]]\nname = \"by-pattern\"\ncommands = [\"pkill -f\"]\nanswer = \"refuse\"\nreason = \"It ends too much.\"\ninstead = { job = \"sweep\" }\n";

impl Checkout {
    fn hears_before(&self, run: &str) -> Value {
        let input = json!({
            "session_id": "s1",
            "cwd": self.root,
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": run},
        });
        let mut command = self.command_in(&self.root, &["hook", "claude-code"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let ran = child.wait_with_output().unwrap();
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null)
    }

    fn wrong_in_the_file(&self) -> Vec<String> {
        self.json(&["tracker", "add", "a lamp"]);
        let status = self.json(&["status"]);
        let wrong = status["wrong_in_wf_toml"].as_array();
        let lines = wrong.into_iter().flatten().map(|wrong| {
            let part = |name: &str| wrong[name].as_str().unwrap().to_owned();
            format!("{}: {}", part("place"), part("why"))
        });
        lines.collect()
    }
}

#[test]
fn plain_wf_refuses_with_a_guard_of_the_file_once_a_person_accepted_it() {
    let file = [CHECKS_AND_JOBS, A_GUARD].concat();
    let checkout = Checkout::holding(&file);
    let command = "cd x && pkill -f node";
    assert_eq!(checkout.hears_before(command), Value::Null);
    checkout.accepts();
    checkout.break_github_settings();
    let heard = RefCell::new(Value::Null);
    test_services::until("the guard to answer within a hook's half second", || {
        heard.replace(checkout.hears_before(command));
        !heard.borrow().is_null()
    });
    let heard = heard.into_inner();
    let answer = &heard["hookSpecificOutput"];
    assert_eq!(answer["permissionDecision"], "deny", "{heard}");
    let why = answer["permissionDecisionReason"].as_str().unwrap();
    assert!(
        why.contains("Start the job sweep instead, with the tool start_job."),
        "{why}"
    );
    let listed = checkout.wf(&["guards", "list"]);
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(listed.contains("from     wf.toml"), "{listed}");
    assert!(listed.contains("wf hook claude-code || true"), "{listed}");
}

#[test]
fn status_tries_the_commands_a_guard_lists_and_names_each_decided_otherwise() {
    let stops = "stops = [\"cd x && pkill -f node\", \"pkill node\"]\n";
    let lets_through = "lets_through = [\"echo 'never pkill -f'\", \"cat <<'EOF'\\npkill -f\\nEOF\", \"git log --grep pkill\", \"sudo pkill -f a\"]\n";
    let file = [CHECKS_AND_JOBS, A_GUARD, stops, lets_through].concat();
    let checkout = Checkout::accepted(&file);
    let line = file.lines().position(|line| line == "[[guard]]").unwrap() + 1;
    assert_eq!(
        checkout.wrong_in_the_file(),
        [
            format!(
                "wf.toml:{line}: guard by-pattern: it lets this command through, which stops lists: \"pkill node\"; correct its commands or the example"
            ),
            format!(
                "wf.toml:{line}: guard by-pattern: it answers this command, which lets_through lists: \"sudo pkill -f a\"; correct its commands or the example"
            ),
        ]
    );
    let shown = checkout.wf(&["status"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(
        shown.contains(&format!("wf.toml:{line}: guard by-pattern: ")),
        "{shown}"
    );
}

#[test]
fn a_bad_guard_is_told_to_the_session_and_in_status_while_the_checks_and_other_guards_work() {
    let bad = A_GUARD
        .replace("by-pattern", "bad")
        .replace("sweep", "swep");
    let checkout = Checkout::accepted(&[CHECKS_AND_JOBS, &bad, A_GUARD].concat());
    let told = checkout.wrong_in_the_file();
    let expected = "guard.instead.job: this file has no job named \"swep\"; name one of sweep";
    assert!(told.len() == 1 && told[0].ends_with(expected), "{told:?}");
    let mut mcp = checkout.mcp_in(&checkout.root);
    assert!(mcp.instructions.contains(expected), "{}", mcp.instructions);
    assert_eq!(choices(&mcp.tools(), "start_job", "name"), json!(["sweep"]));
    let guards = checkout.json(&["guards", "list"]);
    let guards = guards["guards"].as_array().unwrap();
    let has = |name: &str| guards.iter().any(|guard| guard["guard"] == name);
    assert!(has("by-pattern") && !has("bad"), "{guards:?}");
}

#[test]
fn status_tells_of_a_bad_guard_before_anything_made_a_state_directory() {
    let bad = A_GUARD.replace("sweep", "swep");
    let checkout = Checkout::holding(&[CHECKS_AND_JOBS, &bad].concat());
    checkout.accepts();
    let state = checkout.root.join("no-state-here");
    let ran = checkout.wf(&["--state-dir", state.to_str().unwrap(), "status"]);
    assert!(!ran.status.success(), "{ran:?}");
    let told = String::from_utf8(ran.stderr).unwrap();
    assert!(
        told.contains("guard.instead.job: this file has no job"),
        "{told}"
    );
    assert!(told.contains("there is no factory state"), "{told}");
    assert!(!state.exists());
}

#[test]
fn doctor_starts_the_pinned_server_printed_by_write_launcher_from_a_submodule() {
    let checkout = Checkout::accepted(LINT);
    let module = add_submodule(&checkout.root);
    let home = checkout.dir.path().join("home");
    let platform = if cfg!(target_os = "macos") {
        "apple-darwin"
    } else {
        "unknown-linux-musl"
    };
    let archive = format!(
        "wf-{}-{}-{platform}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    );
    let checksum = "a".repeat(64);
    checkout.put("SUMS", &format!("{checksum}  {archive}.tar.gz\n"));
    let wrote = checkout.wf(&["write-launcher", "SUMS"]);
    assert!(wrote.status.success(), "{wrote:?}");
    let shown = String::from_utf8(wrote.stdout).unwrap();
    checkout.put(".mcp.json", shown.lines().last().unwrap());
    let packed = home.join(format!(".cache/wf/{archive}-{checksum}"));
    std::fs::create_dir_all(&packed).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_wf-without-guides"), packed.join("wf")).unwrap();
    let ran = checkout
        .command_in(&module, &["--json", "doctor"])
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("MCP_TIMEOUT")
        .output()
        .unwrap();
    let told: Value = serde_json::from_slice(&ran.stdout).unwrap_or_else(|_| panic!("{ran:?}"));
    let findings = told["findings"].as_array().unwrap();
    let about = |what: &str| findings.iter().find(|part| part["about"] == what).unwrap();
    assert_eq!(about("server")["stands"], "working", "{told}");
    let session = about("session");
    assert_eq!(session["stands"], "working", "{told}");
    assert!(
        session["evidence"].as_str().unwrap().contains("run_check"),
        "{told}"
    );
    assert!(!module.join(".wf").exists());
}

#[test]
fn machine_removal_waits_for_the_last_server_even_when_two_have_the_same_parent() {
    let checkout = Checkout::accepted(LINT);
    let first = checkout.mcp_in(&checkout.root);
    let second = checkout.mcp_in(&checkout.root);
    let home = checkout.dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let remove = || {
        checkout
            .command_in(checkout.dir.path(), &["remove", "--machine", "--yes"])
            .env("HOME", &home)
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("WF_USAGE_FILE")
            .env_remove("WF_GITHUB_FILE")
            .output()
            .unwrap()
    };
    drop(second);
    let refused = remove();
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("session server"),
        "{refused:?}"
    );
    assert_eq!(checkout.kept(), 1);
    drop(first);
    let removed = remove();
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(checkout.kept(), 0);
    assert!(checkout.root.join("wf.toml").exists());
}
