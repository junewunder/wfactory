#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod newer_build;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::Duration;

use newer_build::MovedStore;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serde_json::{Value, json};
use test_services::{MadeOnce, command_in_world};
use uuid::Uuid;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SESSION: &str = "a-session";

struct Factory {
    folder: Option<tempfile::TempDir>,
    origin: PathBuf,
    root: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Factory {
    fn new() -> Factory {
        static MADE: MadeOnce = MadeOnce::new();
        Factory::copied_from(&MADE, |_| {})
    }

    fn with_notes_to_write() -> (Factory, i64) {
        static MADE: MadeOnce = MadeOnce::new();
        let factory = Factory::copied_from(&MADE, |made| {
            assert_eq!(made.add_unit("notes", "Write done"), 1);
        });
        (factory, 1)
    }

    fn copied_from(made: &MadeOnce, holds: impl FnOnce(&Factory)) -> Factory {
        let folder = tempfile::tempdir().unwrap();
        made.put_in(folder.path(), |folder| {
            Factory::makes_its_repositories(folder);
            Factory::makes_its_store(&folder.join("repo"));
            holds(&Factory::at(folder));
        })
        .unwrap();
        let mut factory = Factory::at(folder.path());
        factory.folder = Some(folder);
        factory.has_a_store_id_no_other_has();
        factory
    }

    fn at(folder: &Path) -> Factory {
        Factory {
            folder: None,
            origin: folder.join("origin.git"),
            root: folder.join("repo"),
        }
    }

    fn makes_its_store(root: &Path) {
        let state_dir = root.join(".wf");
        std::fs::create_dir(&state_dir).unwrap();
        store::Store::open(&state_dir.join("state.db"), Uuid::now_v7()).unwrap();
    }

    fn has_a_store_id_no_other_has(&self) {
        let changed = self
            .database()
            .unwrap()
            .execute(
                "UPDATE meta SET value = ?1 WHERE key = 'store_id'",
                [Uuid::now_v7().to_string()],
            )
            .unwrap();
        assert_eq!(changed, 1, "two factories of one id share their services");
    }

    fn database(&self) -> rusqlite::Result<rusqlite::Connection> {
        rusqlite::Connection::open(self.root.join(".wf").join("state.db"))
    }

    fn makes_its_repositories(folder: &Path) {
        let origin = folder.join("origin.git");
        let root = folder.join("repo");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "--bare", "-b", "main"]);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "test"]);
        git(&root, &["config", "user.email", "test@localhost"]);
        std::fs::write(root.join(".gitignore"), ".wf/\n").unwrap();
        std::fs::write(root.join("notes.txt"), "not yet\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "notes"]);
        git(
            &root,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&root, &["push", "-q", "-u", "origin", "main"]);
    }

    fn session_checkout(&self, name: &str) -> PathBuf {
        let tree = self.root.parent().unwrap().join(name);
        git(
            &self.root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("t3/{name}"),
                tree.to_str().unwrap(),
                "origin/main",
            ],
        );
        tree
    }

    fn world(&self) -> &Path {
        self.root.parent().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, self.world());
        command
            .args(args)
            .current_dir(&self.root)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID");
        command
    }

    fn factory(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn start_job(&self, command: &[&str]) -> String {
        let mut args = vec!["--json", "job", "start", "--"];
        args.extend_from_slice(command);
        let started = self.factory(&args);
        assert!(started.status.success(), "{started:?}");
        let job: Value = serde_json::from_slice(&started.stdout).unwrap();
        job["name"].as_str().unwrap().to_owned()
    }

    fn add_notes(&self) -> i64 {
        self.add_notes_titled("Write done")
    }

    fn add_notes_titled(&self, title: &str) -> i64 {
        self.add_unit("notes", title)
    }

    fn add_unit(&self, kind: &str, title: &str) -> i64 {
        let added = self.factory(&[
            "--json",
            "tracker",
            "add",
            "--kind",
            kind,
            "--body",
            "Say it is done.",
            title,
        ]);
        assert!(added.status.success(), "{added:?}");
        let unit: Value = serde_json::from_slice(&added.stdout).unwrap();
        unit["id"].as_i64().unwrap_or_else(|| panic!("{unit}"))
    }

    fn unit(&self, id: i64) -> Value {
        let shown = self.factory(&["--json", "tracker", "show", &id.to_string()]);
        assert!(shown.status.success(), "{shown:?}");
        serde_json::from_slice::<Value>(&shown.stdout).unwrap()["unit"].clone()
    }

    fn origin_notes(&self) -> String {
        git(&self.origin, &["show", "main:notes.txt"])
    }

    fn answered_question_of(&self, unit: i64) {
        self.database()
            .unwrap()
            .execute(
                "INSERT INTO question (title, asked_by_unit, asked_by_attempt, created_at) VALUES ('Which ending?', ?1, 1, 0)",
                [unit],
            )
            .unwrap();
        let answered = self.factory(&["tracker", "answer", "q:1", "--note", "a full stop"]);
        assert!(answered.status.success(), "{answered:?}");
    }

    fn not_counted(&self, id: i64) -> Vec<(i64, String)> {
        let db = self.database().unwrap();
        db.prepare("SELECT attempt, why FROM attempt_not_counted WHERE unit = ?1 ORDER BY attempt")
            .unwrap()
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn jobs(&self) -> rusqlite::Result<Vec<(i64, bool)>> {
        self.database()?
            .prepare("SELECT id, ended_at IS NOT NULL FROM job")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    fn lapse_lease(&self, id: i64) {
        let db = self.database().unwrap();
        let changed = db
            .execute(
                "UPDATE unit SET lease_until = 1 WHERE id = ?1 AND state = 'claimed'",
                [id],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        if self.folder.is_none() {
            return;
        }
        let Ok(jobs) = self.jobs() else {
            return;
        };
        for (id, _) in jobs.iter().filter(|(_, has_ended)| !has_ended) {
            let id = id.to_string();
            let _ = self.command(&["job", "stop", &id]).output();
            let _ = self
                .command(&["job", "wait", &id, "--timeout", "15s"])
                .output();
        }
        if !jobs.is_empty() {
            let _ = self.command(&["job", "sweep"]).output();
        }
    }
}

fn services_left(job_name: &str) -> String {
    let (state_dirs_prefix, _) = job_name.rsplit_once('-').unwrap();
    let listed = Command::new("systemctl")
        .args(["--user", "list-units", "--all", "--plain", "--no-legend"])
        .arg(format!("{state_dirs_prefix}-*"))
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8(listed.stdout).unwrap()
}

fn systemd_shows(job_name: &str, active_state: &str) {
    let service = format!("{job_name}.service");
    let mut listed = String::new();
    for _ in 0..150 {
        listed = services_left(job_name);
        if listed.lines().any(|line| {
            let mut columns = line.split_whitespace();
            columns.next() == Some(service.as_str()) && columns.nth(1) == Some(active_state)
        }) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("systemd never listed {service} as {active_state}, only:\n{listed}");
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
    instructions: String,
}

fn mcp_in(dir: &Path, session: Option<&str>) -> Mcp {
    match session {
        Some(session) => mcp_with(dir, &[("CLAUDE_CODE_SESSION_ID", session)]),
        None => mcp_with(dir, &[]),
    }
}

fn mcp_with(dir: &Path, vars: &[(&str, &str)]) -> Mcp {
    mcp_run_by(FACTORY, &[], dir, vars)
}

fn mcp_run_by(program: &str, args: &[&str], dir: &Path, vars: &[(&str, &str)]) -> Mcp {
    let mut command = command_in_world(program, dir.parent().unwrap());
    command
        .args(args)
        .arg("mcp")
        .current_dir(dir)
        .env_remove("WF_STATE_DIR")
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("T3CODE_HOME")
        .env("CLAUDE_CONFIG_DIR", dir.join("no-claude"))
        .env_remove(HOLDS_TAKES.0)
        .envs(vars.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let mut mcp = Mcp {
        child,
        stdin: Some(stdin),
        stdout,
        next_id: 0,
        instructions: String::new(),
    };
    let initialized = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
    );
    mcp.instructions = initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .to_owned();
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    mcp
}

impl Mcp {
    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn call(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        self.answer(json!({"name": tool, "arguments": arguments}))
    }

    fn answer(&mut self, params: Value) -> (bool, String) {
        let reply = self.request("tools/call", params);
        let result = &reply["result"];
        let refused = result["isError"].as_bool();
        (
            refused.unwrap_or_else(|| panic!("{reply}")),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn answered(&mut self, tool: &str, arguments: Value) -> String {
        let (refused, text) = self.call(tool, arguments);
        assert!(!refused, "{tool}: {text}");
        text
    }

    fn names(&mut self) -> Vec<String> {
        self.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn end(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
    }

    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop(self.stdin.take());
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn commit_notes(tree: &Path, text: &str) {
    std::fs::write(tree.join("notes.txt"), text).unwrap();
    git(tree, &["commit", "-q", "-am", "notes"]);
}

fn work_tree_asked(asked: &str) -> PathBuf {
    let path = asked
        .split("Work in ")
        .nth(1)
        .and_then(|rest| rest.split(": this attempt's work tree").next())
        .unwrap_or_else(|| panic!("the prompt names no work tree: {asked}"));
    PathBuf::from(path)
}

#[derive(Debug, PartialEq, Eq)]
struct Checkout {
    branch: String,
    head: String,
    index: String,
    status: String,
    files: Vec<String>,
}

const OWNERS_FILES: [&str; 3] = ["notes.txt", "staged.txt", "scratch.txt"];

impl Checkout {
    fn dirtied(tree: &Path) -> Checkout {
        std::fs::write(tree.join("notes.txt"), "the owner's own edit\n").unwrap();
        std::fs::write(tree.join("staged.txt"), "staged, not committed\n").unwrap();
        git(tree, &["add", "staged.txt"]);
        std::fs::write(tree.join("scratch.txt"), "never added\n").unwrap();
        Checkout::of(tree)
    }

    fn of(tree: &Path) -> Checkout {
        Checkout {
            branch: git(tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
            head: git(tree, &["rev-parse", "HEAD"]),
            index: git(tree, &["ls-files", "--stage"]),
            status: git(tree, &["status", "--porcelain"]),
            files: OWNERS_FILES
                .iter()
                .map(|name| std::fs::read_to_string(tree.join(name)).unwrap())
                .collect(),
        }
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "asks systemctl which services are left"
)]
fn a_test_that_panics_leaves_no_service_of_its_factorys_running_or_failed_jobs() {
    let factory = Factory::new();
    let running = factory.start_job(&["sleep", "600"]);
    let failed = factory.start_job(&["false"]);
    systemd_shows(&failed, "failed");
    systemd_shows(&running, "active");

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _dropped_as_the_panic_unwinds = factory;
        std::panic::resume_unwind(Box::new("a failed assertion"));
    }));

    assert!(panicked.is_err());
    assert_eq!(services_left(&running), "");
}

#[test]
fn a_tool_for_opened_sessions_gets_the_checkout_and_then_the_work_tree_of_the_unit_it_holds() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let vars = [
        ("CLAUDE_CODE_SESSION_ID", SESSION),
        ("TOOL_FACTORY_OPENED_TOOL", "1"),
    ];
    let mut mcp = mcp_with(&checkout, &vars);
    let before = mcp.answered("where_to_write", json!({}));
    assert_eq!(before, checkout.display().to_string());
    let asked = mcp.answered("take", json!({"unit": id.to_string(), "wait_seconds": 60}));
    let held = mcp.answered("where_to_write", json!({}));
    assert_eq!(held, work_tree_asked(&asked).display().to_string());
}

#[test]
fn a_taken_units_program_reads_personal_settings_from_the_file_and_the_environment() {
    for from_shell in [false, true] {
        let (factory, id) = Factory::with_notes_to_write();
        let config = factory.world().join("config");
        std::fs::create_dir_all(config.join("wf")).unwrap();
        std::fs::write(
            config.join("wf/personal.toml"),
            format!("[all]\nshow_title = {}", !from_shell),
        )
        .unwrap();
        let mut vars = vec![
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            ("XDG_CONFIG_HOME", config.to_str().unwrap()),
        ];
        if from_shell {
            vars.push(("WF_PERSONAL_SHOW_TITLE", "true"));
        }
        let mut mcp = mcp_with(&factory.session_checkout("session"), &vars);
        let asked = mcp.answered("take", json!({"unit": id.to_string(), "wait_seconds": 60}));
        assert!(
            asked.contains("Write the word done into notes.txt.\n\nWrite done"),
            "{asked}"
        );
    }
}

#[test]
fn a_bad_personal_file_refuses_taking_and_leaves_other_tools_available() {
    let (factory, id) = Factory::with_notes_to_write();
    let config = factory.world().join("config");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    std::fs::write(config.join("wf/personal.toml"), "[all]\nshow_titel = true").unwrap();
    let mut mcp = mcp_with(
        &factory.root,
        &[
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            ("XDG_CONFIG_HOME", config.to_str().unwrap()),
        ],
    );
    let (refused, why) = mcp.call("take", json!({"unit": id.to_string()}));
    assert!(
        refused && why.contains("show_titel") && why.contains("show_title"),
        "{why}"
    );
    let notes = mcp.answered("show_file", json!({"path": "notes.txt"}));
    assert!(notes.contains("not yet"), "{notes}");
}

#[test]
fn an_owners_session_takes_a_unit_its_program_checks_the_work_and_lands_it() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let before = Checkout::dirtied(&checkout);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    assert!(
        mcp.instructions
            .contains("To work one of the factory's units in this session, call take"),
        "{}",
        mcp.instructions
    );
    assert_eq!(
        mcp.names(),
        [
            "take",
            "submit",
            "run_check",
            "read_inputs",
            "past_answers",
            "start_job",
            "job",
            "count_lines",
            "count_words",
            "show_file",
            "needed_checks",
            "failed_before",
            "verified",
            "run_by_person",
            "github_read"
        ]
    );
    let (refused, text) = mcp.call("submit", json!({"outcome": "done", "report": "early"}));
    assert!(refused, "{text}");
    assert!(
        text.contains("call take with a unit's id or key first"),
        "{text}"
    );

    factory.answered_question_of(id);
    let past = mcp.answered("past_answers", json!({"words": "ending"}));
    assert!(
        past.ends_with(&format!(
            "answer given to Write done (unit {id}); this session holds no unit"
        )),
        "{past}"
    );

    let asked = mcp.answered("take", json!({"unit": id.to_string(), "wait_seconds": 60}));
    let past = mcp.answered("past_answers", json!({"words": "ending"}));
    assert!(
        past.ends_with(&format!(
            "answer given to this unit, Write done (unit {id})"
        )),
        "{past}"
    );
    assert!(
        asked.contains("Write the word done into notes.txt."),
        "{asked}"
    );
    assert!(asked.contains("Say it is done."), "{asked}");
    let tree = work_tree_asked(&asked);
    assert!(tree.starts_with(factory.root.join(".wf")), "{asked}");
    assert_eq!(Checkout::of(&checkout), before);
    let (refused, text) = mcp.call("run_check", json!({"check": "has_notes"}));
    assert!(refused, "{text}");
    assert!(
        text.ends_with("run_check's check is one of: says_done"),
        "a session holding a unit keeps that unit's checks: {text}"
    );
    let (refused, text) = mcp.call("needed_checks", json!({}));
    assert!(
        refused && text.contains(&format!("the session is working unit {id} ")),
        "{text}"
    );
    let unit = factory.unit(id);
    assert_eq!(unit["state"], "claimed");
    assert_eq!(unit["holder"], format!("claude-session-{SESSION}"));

    let status = factory.factory(&["status"]);
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(
        status.contains(&format!(
            "  session claude-session-{SESSION} someone opened: unit {id} (Write done) at attempt 1, session since "
        )),
        "{status}"
    );
    let counted = mcp.answered("count_lines", json!({"path": "notes.txt"}));
    assert!(
        counted.starts_with(&format!(
            "notes.txt has 1 lines, in the work tree of unit {id}"
        )),
        "{counted}"
    );
    let started = mcp.answered("start_job", json!({"name": "count_note_lines"}));
    assert!(
        started.contains("when you submit the unit, unless you submit waits with its id as job"),
        "{started}"
    );
    let ran = mcp.answered(
        "job",
        json!({"id": job_started(&started), "wait_seconds": 60}),
    );
    assert!(ran.contains("succeeded"), "{ran}");
    assert!(ran.trim_end().ends_with('1'), "{ran}");
    let checked = mcp.answered(
        "run_check",
        json!({"check": "says_done", "wait_seconds": 60}),
    );
    assert!(checked.contains("failed"), "{checked}");
    assert!(
        checked.contains("Full output for job"),
        "Show the owner where to read this check's output: {checked}"
    );

    std::fs::write(tree.join("notes.txt"), "done\n").unwrap();
    let (refused, text) = mcp.call("submit", json!({"outcome": "done", "report": "wrote it"}));
    assert!(refused, "{text}");
    assert!(text.starts_with("commit first"), "{text}");
    assert!(text.contains("notes.txt"), "{text}");

    commit_notes(&tree, "almost\n");
    let again = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote it", "wait_seconds": 120}),
    );
    assert!(
        again.contains("The last try did not pass: the check says_done failed"),
        "{again}"
    );

    mcp.kill();
    let saved = git(&tree, &["rev-parse", "HEAD"]);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let read_alone: String = mcp.instructions.chars().take(512).collect();
    assert!(
        read_alone.contains(&format!(
            "This session holds unit {id} (Write done) at attempt 1: call take with no unit to see what its program asks."
        )),
        "{}",
        mcp.instructions
    );
    let picked_up = mcp.answered("take", json!({"wait_seconds": 60}));
    assert!(
        picked_up.contains("The last try did not pass: the check says_done failed"),
        "{picked_up}"
    );
    assert_eq!(work_tree_asked(&picked_up), tree);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), saved);

    commit_notes(&tree, "done\n");
    let head = git(&tree, &["rev-parse", "HEAD"]);
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    assert!(ended.contains("This session holds no unit now"), "{ended}");
    assert_eq!(factory.origin_notes(), "done");
    assert_eq!(factory.unit(id)["state"], "done");
    assert_eq!(
        git(
            &factory.origin,
            &["merge-base", "--is-ancestor", &head, "main"]
        ),
        ""
    );

    let (refused, text) = mcp.call("take", json!({}));
    assert!(refused, "{text}");
    assert!(
        text.contains(&format!(
            "This session no longer holds unit {id} (Write done): it moved on and is done"
        )),
        "{text}"
    );
    assert_eq!(Checkout::of(&checkout), before);
}

struct Scripted {
    dir: PathBuf,
}

impl Scripted {
    fn beside(factory: &Factory) -> Scripted {
        let dir = factory.root.parent().unwrap().join("scripted");
        std::fs::create_dir_all(&dir).unwrap();
        let scripted = Scripted { dir };
        scripted.write(
            "worker",
            r#"#!/bin/bash
set -eu
root=$(dirname "$0")
if [ -e "$root/first" ]; then
  asked=second wrote=done
else
  asked=first wrote=almost
fi
cp "$WF_PROMPT_FILE" "$root/$asked"
echo "$wrote" > notes.txt
eval "$WF_SUBMIT --outcome done --report 'wrote $wrote'"
"#,
        );
        scripted
    }

    fn with_a_tool_to_wrap(self) -> Scripted {
        self.write(
            "tool",
            r#"#!/bin/sh
[ -e "$(dirname "$0")/needed" ] || { echo "a program this tool needs is missing"; exit 3; }
grep -q done notes.txt || { echo "notes.txt does not say done, only: $(cat notes.txt)"; exit 1; }
"#,
        );
        self
    }

    fn write(&self, name: &str, program: &str) {
        os::write_program(self.dir.join(name), program).unwrap();
    }

    fn lane(&self, factory: &Factory, until: &str) -> Command {
        let mut lane = factory.command(&["lane", "--name", "a", until]);
        lane.env("TOOL_FACTORY_WORKER", self.dir.join("worker"));
        lane
    }

    fn lane_wrapping_the_tool(&self, factory: &Factory, until: &str) -> Command {
        let mut lane = self.lane(factory, until);
        lane.env("TOOL_FACTORY_WRAPPED_TOOL", self.dir.join("tool"))
            .env("TOOL_FACTORY_CHECKS_RUN_AGAIN", "0");
        lane
    }

    #[track_caller]
    fn lands_once_the_second_session_reads_what_the_check_printed(
        &self,
        factory: &Factory,
        mut lane: Command,
    ) {
        let id = factory.add_notes();
        let worked = lane.output().unwrap();
        assert!(worked.status.success(), "{worked:?}");
        assert_eq!(factory.unit(id)["state"], "done", "{worked:?}");
        assert_eq!(factory.origin_notes(), "done");
        let asked = |session: &str| std::fs::read_to_string(self.dir.join(session)).unwrap();
        let printed = "\nnotes.txt does not say done, only: almost\n";
        assert!(!asked("first").contains(printed), "{}", asked("first"));
        assert!(asked("second").contains(printed), "{}", asked("second"));
    }
}

fn assert_no_github_token_in(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            assert_no_github_token_in(&entry.path());
        } else if kind.is_file() {
            let contents = std::fs::read(entry.path()).unwrap();
            assert!(
                !String::from_utf8_lossy(&contents).contains("synthetic-ticket-"),
                "give the token only to gh, never to Factory::env or a job: found it in {}",
                entry.path().display()
            );
        }
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane under a stand-in for systemd"
)]
fn only_gh_gets_the_factory_or_lane_token_and_an_opened_session_gets_neither() {
    let (factory, id) = Factory::with_notes_to_write();
    let scripts = Scripted::beside(&factory);
    let services = test_services::StandIn::install(&scripts.dir).unwrap();
    scripts.write("token", "#!/bin/sh\necho synthetic-ticket-\"$1\"\n");
    scripts.write(
        "gh",
        r#"#!/bin/sh
case "$GH_TOKEN" in
  synthetic-ticket-write) echo "writer refused: $GH_TOKEN" >&2; exit 1;;
  synthetic-ticket-read) echo "$GH_TOKEN" >&2; echo "done as reader";;
  "") echo "ordinary sign-in";;
  *) exit 2;;
esac
"#,
    );
    scripts.write(
        "worker",
        r#"#!/bin/sh
set -eu
test -z "${GH_TOKEN:-}"
test "$(gh auth git-credential get)" = "ordinary sign-in"
gh api user > notes.txt
eval "$WF_SUBMIT --outcome done --report 'wrote notes'"
"#,
    );
    let config = factory.world().join("config");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    let token = scripts.dir.join("token");
    std::fs::write(
        config.join("wf/github.toml"),
        format!(
            "[tool-factory]\nfactory = [{token:?}, \"write\"]\nsession = [{token:?}, \"read\"]\n"
        ),
    )
    .unwrap();
    let path = format!(
        "{}:{}",
        scripts.dir.display(),
        std::env::var("PATH").unwrap()
    );
    let github = factory.world().join("github.json");
    let runtime = services.runtime_dir();
    let env = [
        ("PATH", path.as_str()),
        ("XDG_CONFIG_HOME", config.to_str().unwrap()),
        (test_services::RUNTIME_DIR_ENV, runtime.to_str().unwrap()),
        (lane::GITHUB_FILE_ENV, github.to_str().unwrap()),
        ("GH_TOKEN", ""),
        ("GITHUB_TOKEN", ""),
    ];
    let writer = factory
        .command(&["pr", "show", "7"])
        .envs(env)
        .env("TOOL_FACTORY_PULLS", "1")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&writer.stderr);
    assert!(error.contains("writer refused"), "{writer:?}");
    assert!(
        !error.contains("synthetic-ticket-"),
        "hide the token in gh errors"
    );
    let lane = scripts.lane(&factory, "--once").envs(env).output().unwrap();
    assert!(lane.status.success(), "{lane:?}");
    assert_eq!(factory.unit(id)["state"], "done", "{lane:?}");
    assert_eq!(factory.origin_notes(), "done as reader");
    let mut mcp = mcp_with(&factory.root, &env);
    let log = mcp.answered("github_read", json!({"kind":"job","number":7}));
    assert!(log.contains("ordinary sign-in"), "{log}");
    mcp.end();
    assert_no_github_token_in(&factory.root.join(".wf"));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_lanes_next_session_is_asked_with_the_line_the_failed_check_printed() {
    let factory = Factory::new();
    let scripted = Scripted::beside(&factory);
    let lane = scripted.lane(&factory, "--until-empty");
    scripted.lands_once_the_second_session_reads_what_the_check_printed(&factory, lane);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_wrapped_tools_exit_1_is_a_failure_whose_output_reaches_the_next_session() {
    let factory = Factory::new();
    let scripted = Scripted::beside(&factory).with_a_tool_to_wrap();
    std::fs::write(scripted.dir.join("needed"), "").unwrap();
    let lane = scripted.lane_wrapping_the_tool(&factory, "--until-empty");
    scripted.lands_once_the_second_session_reads_what_the_check_printed(&factory, lane);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_wrapped_tools_exit_for_a_broken_setup_is_no_verdict_and_starts_no_second_session() {
    let (factory, id) = Factory::with_notes_to_write();
    let scripted = Scripted::beside(&factory).with_a_tool_to_wrap();

    let worked = scripted
        .lane_wrapping_the_tool(&factory, "--once")
        .output()
        .unwrap();

    assert!(worked.status.success(), "{worked:?}");
    let said = String::from_utf8_lossy(&worked.stderr);
    assert!(
        said.contains("says_done gave no verdict: could not run: exit 75"),
        "{worked:?}"
    );
    assert_eq!(factory.unit(id)["state"], "queued", "{worked:?}");
    assert!(scripted.dir.join("first").exists(), "{worked:?}");
    assert!(!scripted.dir.join("second").exists(), "{worked:?}");
}

fn job_started(started: &str) -> i64 {
    started
        .split("as job ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|job| job.parse().ok())
        .unwrap_or_else(|| panic!("{started}"))
}

const WAITS_REFUSED: &str =
    "waits is refused, so nothing was submitted and the unit is still this session's: ";

fn waits_on(job: Value) -> Value {
    json!({"outcome": "waits", "report": "then I read the count", "job": job, "wait_seconds": 60})
}

fn command_for_the_background(waiting: &str) -> String {
    waiting
        .split('`')
        .find(|quoted| quoted.contains(" job wait "))
        .unwrap_or_else(|| panic!("no command to run in the background: {waiting}"))
        .to_owned()
}

fn in_the_background(factory: &Factory, command: &str) -> Child {
    command_in_world("sh", factory.world())
        .args(["-c", command])
        .current_dir(&factory.root)
        .env_remove("WF_STATE_DIR")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn said_with(code: i32, ran: Child) -> String {
    let output = ran.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn hold_open(notes: &Path) {
    std::fs::remove_file(notes).unwrap();
    let made = Command::new("mkfifo").arg(notes).status().unwrap();
    assert!(made.success());
}

const A_JOB_OPENS_ITS_PIPE_WITHIN: Duration = Duration::from_secs(60);

fn open_once_read(pipe: &Path, job: &str, limit: Duration) -> Result<std::fs::File, String> {
    let asked = os::call_began();
    loop {
        match rustix::fs::open(pipe, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
            Ok(opened) => return Ok(opened.into()),
            Err(Errno::NXIO) if asked.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(Errno::NXIO) => {
                return Err(format!(
                    "{job} did not open {} to read it within {limit:?}: see whether it ever ran",
                    pipe.display()
                ));
            }
            Err(other) => return Err(format!("open {}: {other}", pipe.display())),
        }
    }
}

fn open_once_job_reads(pipe: &Path, job: i64) -> std::fs::File {
    let job = format!("the job count_note_lines (job {job})");
    open_once_read(pipe, &job, A_JOB_OPENS_ITS_PIPE_WITHIN).unwrap_or_else(|why| panic!("{why}"))
}

#[test]
fn a_pipe_its_job_never_opens_fails_the_test_within_the_limit_and_names_the_job() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("notes.txt");
    std::fs::write(&pipe, "").unwrap();
    hold_open(&pipe);
    let why = open_once_read(&pipe, "the job never-ran", Duration::from_millis(50)).unwrap_err();
    assert!(
        why.starts_with("the job never-ran did not open ") && why.contains("within 50ms"),
        "{why}"
    );
}

#[test]
fn an_owners_session_waits_on_a_job_holding_nothing_then_takes_the_unit_again_and_lands_it() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("`submit` `waits` with its id"), "{asked}");
    let tree = work_tree_asked(&asked);
    let notes = tree.join("notes.txt");
    hold_open(&notes);
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));

    let waiting = mcp.answered("submit", waits_on(json!(job)));
    assert!(
        waiting.contains(&format!("job:{job}"))
            && waiting.contains("this session holds no unit now")
            && waiting.contains(&format!("has ended, call take with unit {id}")),
        "{waiting}"
    );
    let unit = factory.unit(id);
    assert_eq!(unit["state"], "waiting");
    assert_eq!(unit["holder"], Value::Null);
    let (refused, text) = mcp.call("take", json!({"unit": id, "wait_seconds": 0}));
    assert!(refused, "{text}");
    assert!(
        text.contains("the wait is not over") && text.contains("once it is, take it"),
        "{text}"
    );

    let command = command_for_the_background(&waiting);
    let shorter = command.replace("--timeout 25m", "--timeout 1s");
    assert_ne!(shorter, command);
    let not_yet = said_with(2, in_the_background(&factory, &shorter));
    assert!(
        not_yet.contains("no job ended within 1s")
            && not_yet.contains(&format!("still running: job {job} "))
            && not_yet.contains("Run this command again")
            && !not_yet.contains("Call take"),
        "{not_yet}"
    );

    let mut wakes = in_the_background(&factory, &command);
    let mut holds_the_job = open_once_job_reads(&notes, job);
    assert!(wakes.try_wait().unwrap().is_none(), "the job still runs");
    holds_the_job.write_all(b"one\ntwo\n").unwrap();
    drop(holds_the_job);
    let woken = said_with(0, wakes);
    assert!(
        woken.contains(&format!("the job count_note_lines (job {job}) succeeded"))
            && woken.contains(&format!("Call take with unit {id} to go on with it")),
        "{woken}"
    );
    let again = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(
        again.contains(&format!("the job count_note_lines (job {job}) succeeded")),
        "{again}"
    );
    assert_eq!(work_tree_asked(&again), tree);
    assert_eq!(factory.unit(id)["attempt"], 1);
    std::fs::remove_file(&notes).unwrap();
    commit_notes(&tree, "done\n");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    assert_eq!(factory.origin_notes(), "done");
}

impl Factory {
    fn told_at_a_start(&self, session: &str, source: &str) -> String {
        self.told_with(session, source, ("TOOL_FACTORY_TELLS_HOLDINGS", "1"))
    }

    fn told_with(&self, session: &str, source: &str, setting: (&str, &str)) -> String {
        self.told_with_all(session, source, &[setting])
    }

    fn told_with_all(&self, session: &str, source: &str, settings: &[(&str, &str)]) -> String {
        let mut hook = self
            .command(&["hook", "claude-code"])
            .envs(settings.iter().copied())
            .env("CLAUDE_CODE_SESSION_ID", session)
            .env("CLAUDE_PID", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = self.start_event(session, source);
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        if output.stdout.is_empty() {
            return String::new();
        }
        text_for_the_agent(&output.stdout)
    }

    fn start_event(&self, session: &str, source: &str) -> Value {
        json!({
            "session_id": session,
            "cwd": self.root,
            "hook_event_name": "SessionStart",
            "source": source,
        })
    }

    fn waited_in_the_app(&self, id: i64, session: &str) -> Output {
        self.command(&["job", "wait", &id.to_string(), "--timeout", "30s"])
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("CLAUDE_CODE_SESSION_ID", session)
            .output()
            .unwrap()
    }

    fn wait_for_job(&self, id: i64) {
        let waited = self.factory(&["job", "wait", &id.to_string(), "--timeout", "30s"]);
        assert!(waited.status.success(), "{waited:?}");
    }
}

fn text_for_the_agent(answer: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(answer).unwrap();
    answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"))
        .to_owned()
}

fn job_named_in(told: &str) -> i64 {
    told.split("(job ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{told}"))
}

#[test]
fn a_session_compacted_while_its_unit_waits_on_its_job_hears_of_the_job_and_to_take_the_unit_again()
{
    let (factory, unit) = Factory::with_notes_to_write();
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": unit, "wait_seconds": 60}));
    let notes = work_tree_asked(&asked).join("notes.txt");
    hold_open(&notes);
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));
    mcp.answered("submit", waits_on(json!(job)));
    assert_eq!(factory.unit(unit)["state"], "waiting");

    let other = mcp_in(&factory.root, Some("another-session"));
    assert_eq!(factory.told_at_a_start("another-session", "compact"), "");
    other.end();
    let told = factory.told_at_a_start(SESSION, "compact");
    assert!(
        told.starts_with(&format!(
            "Unit {unit} (Write done), which this session no longer holds, waits on the job count_note_lines (job {job}) that this session started, running since 20"
        )) && told.contains(&format!("Once that job has ended, call take with unit {unit} to"))
            && told.contains(&format!(" job wait {job} --timeout "))
            && !told.contains("call job with")
            && told.lines().count() == 1,
        "{told}"
    );

    open_once_job_reads(&notes, job)
        .write_all(b"one\ntwo\n")
        .unwrap();
    factory.wait_for_job(job);
    let told = factory.told_at_a_start(SESSION, "compact");
    let lines: Vec<&str> = told.lines().collect();
    let [take, ended] = lines[..] else {
        panic!("{told}");
    };
    assert!(
        take.contains(&format!("has ended: call take with unit {unit} to")),
        "{told}"
    );
    assert!(
        ended.contains(&format!(
            "the job count_note_lines (job {job}) succeeded (exit 0)"
        )),
        "{told}"
    );
    assert_eq!(
        factory.told_at_a_start(SESSION, "compact"),
        take,
        "how a job ended is told once, and the unit is still to be taken"
    );

    std::fs::remove_file(&notes).unwrap();
    std::fs::write(&notes, "not yet\n").unwrap();
    mcp.answered("take", json!({"unit": unit, "wait_seconds": 60}));
    let told = factory.told_at_a_start(SESSION, "compact");
    assert!(
        told.starts_with(&format!("This session holds unit {unit} ")) && told.lines().count() == 1,
        "{told}"
    );
}

#[test]
fn a_compacted_session_hears_of_the_check_of_its_unit_as_run_check_knows_it_and_once_how_it_ended()
{
    let (factory, unit) = Factory::with_notes_to_write();
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": unit, "wait_seconds": 60}));
    let notes = work_tree_asked(&asked).join("notes.txt");
    let check = |mcp: &mut Mcp, wait: u64| {
        mcp.answered(
            "run_check",
            json!({"check": "says_done", "wait_seconds": wait}),
        )
    };
    let answered = check(&mut mcp, 30);
    assert!(answered.contains("failed"), "{answered}");
    let holds = factory.told_at_a_start(SESSION, "compact");
    assert!(
        holds.starts_with(&format!("This session holds unit {unit} "))
            && holds.lines().count() == 1,
        "a verdict run_check answered is not told again: {holds}"
    );

    hold_open(&notes);
    let running = check(&mut mcp, 0);
    assert!(running.contains("is still running"), "{running}");
    let told = factory.told_at_a_start(SESSION, "compact");
    let runs = told
        .strip_prefix(&format!("{holds}\n"))
        .unwrap_or_else(|| panic!("{told}"));
    let job = job_named_in(runs);
    assert!(
        runs.starts_with(&format!(
            "The check says_done of this session's unit (job {job}) has been running since 20"
        )) && runs.contains("call run_check with check says_done to hear")
            && runs.lines().count() == 1,
        "{told}"
    );
    assert!(running.contains(&format!("job {job}")), "{running}");

    let first_read =
        open_once_read(&notes, "the check says_done", A_JOB_OPENS_ITS_PIPE_WITHIN).unwrap();
    std::fs::remove_file(&notes).unwrap();
    std::fs::write(&notes, "not yet\n").unwrap();
    drop(first_read);
    let waited = factory.factory(&["job", "wait", &job.to_string(), "--timeout", "30s"]);
    assert_eq!(waited.status.code(), Some(1), "{waited:?}");
    let told = factory.told_at_a_start(SESSION, "compact");
    assert!(
        told.starts_with(&format!(
            "{holds}\nEnded since you last heard of it: the job says_done (job {job}) failed (exit 1)"
        )),
        "{told}"
    );
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), holds);
}

#[test]
fn a_session_with_checks_only_is_sent_to_job_with_the_id_of_its_running_check() {
    const CHECKS_ONLY: (&str, &str) = ("TOOL_FACTORY_CHECKS_ONLY", "1");
    let factory = Factory::new();
    let notes = factory.root.join("notes.txt");
    let mut mcp = mcp_with(
        &factory.root,
        &[CHECKS_ONLY, ("CLAUDE_CODE_SESSION_ID", SESSION)],
    );
    let tools = mcp.names();
    assert!(
        ["run_check", "job"].map(|tool| tools.iter().any(|name| name == tool)) == [true, true]
            && !tools.iter().any(|name| name == "start_job"),
        "{tools:?}"
    );
    hold_open(&notes);
    let check = json!({"check": "has_notes", "wait_seconds": 0});
    let running = mcp.answered("run_check", check.clone());
    assert!(running.contains("is still running"), "{running}");
    let told = factory.told_with(SESSION, "compact", CHECKS_ONLY);
    let job = job_named_in(&told);
    assert!(
        told.starts_with(&format!(
            "This session's job has_notes (job {job}) has been running since 20"
        )) && told
            .trim_end()
            .ends_with(&format!("call job with id {job} to see how it is going.")),
        "{told}"
    );
    let looked = mcp.answered("job", json!({"id": job, "wait_seconds": 0}));
    assert!(
        looked.starts_with(&format!("the job has_notes (job {job}) is still running")),
        "{looked}"
    );
    let followed = mcp.answered("run_check", check);
    assert!(
        followed.contains("is still running") && followed.contains(&format!("job {job}")),
        "{followed}"
    );
}

#[test]
fn how_a_job_ended_is_not_told_again_when_the_sessions_lock_is_another_servers() {
    let factory = Factory::new();
    let _holds_the_lock = mcp_in(&factory.root, Some(SESSION));
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_notes"})));
    let waited = factory.waited_in_the_app(job, SESSION);
    assert!(waited.status.success(), "{waited:?}");
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), "");
}

const RUNS_WHAT_IT_READS: &str =
    r#"while read -r line <"$ORDERS"; do eval "$line" >"$ANSWERS"; done"#;

struct Codex {
    child: Child,
    orders: PathBuf,
    answers: PathBuf,
}

impl Codex {
    fn in_the_checkout_of(factory: &Factory) -> Codex {
        let dir = factory.root.parent().unwrap();
        let program = dir.join("codex");
        std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
        let [orders, answers] = ["orders", "answers"].map(|name| {
            let pipe = dir.join(name);
            assert!(
                Command::new("mkfifo")
                    .arg(&pipe)
                    .status()
                    .unwrap()
                    .success()
            );
            pipe
        });
        let child = command_in_world(program.to_str().unwrap(), factory.world())
            .args(["-c", RUNS_WHAT_IT_READS])
            .current_dir(&factory.root)
            .env("ORDERS", &orders)
            .env("ANSWERS", &answers)
            .env("FACTORY", FACTORY)
            .env("TOOL_FACTORY_TELLS_HOLDINGS", "1")
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        Codex {
            child,
            orders,
            answers,
        }
    }

    fn runs(&self, line: &str) -> Vec<u8> {
        let (orders, answers) = (self.orders.clone(), self.answers.clone());
        let order = format!("{line}\n");
        let (sent, answered) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::fs::write(orders, order).unwrap();
            let _ = sent.send(std::fs::read(answers).unwrap());
        });
        answered
            .recv_timeout(A_JOB_OPENS_ITS_PIPE_WITHIN)
            .unwrap_or_else(|why| panic!("{line} did not end in the Codex session: {why}"))
    }
}

struct ServerInCodex {
    calls: std::fs::File,
    replies: PathBuf,
}

impl ServerInCodex {
    fn started_by(codex: &Codex) -> ServerInCodex {
        let dir = codex.orders.parent().unwrap();
        let [calls, replies] = ["calls", "replies"].map(|name| dir.join(name));
        let made = Command::new("mkfifo").arg(&calls).status().unwrap();
        assert!(made.success());
        let held_open = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&calls)
            .unwrap();
        codex.runs(&format!(
            "\"$FACTORY\" mcp <{} >{} 2>/dev/null &",
            calls.display(),
            replies.display()
        ));
        ServerInCodex {
            calls: held_open,
            replies,
        }
    }

    fn answers(&mut self, id: i64, method: &str, params: &Value) -> Value {
        let asks = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.calls, "{asks}").unwrap();
        let asked = os::call_began();
        while asked.elapsed() < A_JOB_OPENS_ITS_PIPE_WITHIN {
            let answered = std::fs::read_to_string(&self.replies)
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|reply| reply["id"] == id);
            if let Some(reply) = answered {
                return reply["result"].clone();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the server in the Codex session did not answer {method} {id}");
    }
}

impl Drop for Codex {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn how_a_job_ended_is_not_told_again_to_a_codex_session_with_no_holder_that_waited_for_it() {
    let factory = Factory::new();
    let dir = factory.root.parent().unwrap();
    let compacts = dir.join("compacts.json");
    std::fs::write(
        &compacts,
        factory
            .start_event("a-codex-session", "compact")
            .to_string(),
    )
    .unwrap();
    let codex = Codex::in_the_checkout_of(&factory);
    let mut server = ServerInCodex::started_by(&codex);
    let mut starts_a_job = |id: i64| -> i64 {
        let call = json!({"name": "start_job", "arguments": {"name": "count_notes"}});
        let answer = server.answers(id, "tools/call", &call);
        job_started(answer["content"][0]["text"].as_str().unwrap())
    };
    let is_told = || codex.runs(&format!("\"$FACTORY\" hook codex <{}", compacts.display()));

    let waited_for = starts_a_job(1);
    codex.runs(&format!("\"$FACTORY\" job wait {waited_for}"));
    assert_eq!(String::from_utf8(is_told()).unwrap().trim(), "{}");

    let unheard = starts_a_job(2);
    factory.wait_for_job(unheard);
    let told = text_for_the_agent(&is_told());
    assert_eq!(job_named_in(&told), unheard, "{told}");
}

fn transcript_with(factory: &Factory, calls: &[(&str, Value, &str)]) -> tempfile::TempDir {
    let mut lines = vec![json!({"type": "user", "message": {"content": "Write the notes"}})];
    for (nth, (tool, input, said)) in calls.iter().enumerate() {
        lines.push(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": nth.to_string(), "name": tool, "input": input},
        ]}}));
        lines.push(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": nth.to_string(), "content": said},
        ]}}));
    }
    let config = tempfile::tempdir().unwrap();
    let project = config.path().join("projects/a-project");
    std::fs::create_dir_all(&project).unwrap();
    let mut transcript = String::new();
    for (mut line, second) in lines.into_iter().zip(10..) {
        line["uuid"] = json!(second.to_string());
        line["sessionId"] = json!(SESSION);
        line["timestamp"] = json!(format!("2026-01-01T00:00:{second}Z"));
        line["cwd"] = json!(factory.root);
        transcript.push_str(&format!("{line}\n"));
    }
    std::fs::write(project.join(format!("{SESSION}.jsonl")), transcript).unwrap();
    config
}

#[test]
fn a_compacted_session_hears_of_its_unit_and_its_own_jobs_once_beside_its_facts_and_until_it_has_them_no_more()
 {
    let (factory, unit) = Factory::with_notes_to_write();
    let mut other = mcp_in(&factory.root, Some("another-session"));
    let others = job_started(&other.answered("start_job", json!({"name": "count_slowly"})));
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), "");

    let asked = mcp.answered("take", json!({"unit": unit.to_string()}));
    let tree = work_tree_asked(&asked);
    let slow_began = mcp.answered("start_job", json!({"name": "count_slowly"}));
    let slow = job_started(&slow_began);
    let counted_began = mcp.answered("start_job", json!({"name": "count_note_lines"}));
    let counted = job_started(&counted_began);
    factory.wait_for_job(counted);
    assert_ne!(slow, others);

    assert_eq!(factory.told_at_a_start(SESSION, "startup"), "");
    assert_eq!(factory.told_at_a_start(SESSION, "clear"), "");
    let told = factory.told_at_a_start(SESSION, "compact");
    let lines: Vec<&str> = told.lines().collect();
    let [holds, runs, ended] = lines[..] else {
        panic!("{told}");
    };
    assert!(
        holds.starts_with(&format!(
            "This session holds unit {unit} (Write done) at attempt 1: call take"
        )) && holds.ends_with(&format!("Its work tree is {}.", tree.display())),
        "{told}"
    );
    assert!(
        runs.starts_with(&format!(
            "This session's job count_slowly (job {slow}) has been running since 20"
        )),
        "{told}"
    );
    assert!(
        ended.contains(&format!(
            "the job count_note_lines (job {counted}) succeeded (exit 0)"
        )),
        "{told}"
    );
    mcp.answered("job", json!({"id": slow, "wait_seconds": 0}));
    assert!(mcp.answered("take", json!({})).contains("Its program asks"));

    let resumed = factory.told_at_a_start(SESSION, "resume");
    assert_eq!(
        resumed.lines().collect::<Vec<_>>(),
        [holds, runs],
        "how a job ended is told once"
    );

    let how_it_ended = mcp.answered("job", json!({"id": counted, "wait_seconds": 0}));
    let config = transcript_with(
        &factory,
        &[
            (
                "mcp__wf__start_job",
                json!({"name": "count_slowly"}),
                &slow_began,
            ),
            (
                "mcp__wf__start_job",
                json!({"name": "count_note_lines"}),
                &counted_began,
            ),
            ("mcp__wf__job", json!({"id": counted}), &how_it_ended),
            (
                "Edit",
                json!({"file_path": factory.root.join("notes.txt")}),
                "edited",
            ),
        ],
    );
    let both = factory.told_with_all(
        SESSION,
        "compact",
        &[
            ("TOOL_FACTORY_TELLS_FACTS_TOO", "1"),
            ("CLAUDE_CONFIG_DIR", config.path().to_str().unwrap()),
        ],
    );
    for once in [
        holds,
        runs,
        "count_slowly",
        "count_note_lines",
        "- job count_note_lines: passed",
        "- notes.txt",
        "Write the notes",
    ] {
        assert_eq!(both.matches(once).count(), 1, "{once:?} in: {both}");
    }

    mcp.answered(
        "submit",
        json!({"outcome": "hands_back", "report": "later"}),
    );
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), runs);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn a_session_resumed_after_its_server_died_hears_of_the_job_its_new_server_accepts() {
    let factory = Factory::new();
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let slow = job_started(&mcp.answered("start_job", json!({"name": "count_slowly"})));
    mcp.kill();
    assert_eq!(factory.told_at_a_start("another-session", "resume"), "");
    let told = factory.told_at_a_start(SESSION, "resume");
    assert!(
        told.contains(&format!("job count_slowly (job {slow}) has been running")),
        "{told}"
    );
    let mut next = mcp_in(&factory.root, Some(SESSION));
    next.answered("job", json!({"id": slow, "wait_seconds": 0}));
    next.end();
    let told = factory.told_at_a_start(SESSION, "resume");
    assert!(
        told.contains(&format!(
            "the job count_slowly (job {slow}) was stopped: the session that started it has ended"
        )),
        "{told}"
    );
}

#[test]
fn a_compacted_session_hears_of_a_failed_check_unless_an_answer_already_told_it() {
    let factory = Factory::new();
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let check = |mcp: &mut Mcp, wait: u64| {
        mcp.answered(
            "run_check",
            json!({"check": "has_notes", "wait_seconds": wait}),
        )
    };
    let answered = check(&mut mcp, 30);
    assert!(answered.contains("failed"), "{answered}");
    let counted = job_started(&mcp.answered("start_job", json!({"name": "count_notes"})));
    let answered = mcp.answered("job", json!({"id": counted, "wait_seconds": 30}));
    assert!(answered.contains("succeeded"), "{answered}");
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), "");

    let heard_by_a_command =
        job_started(&mcp.answered("start_job", json!({"name": "count_notes"})));
    let waited = factory
        .command(&["job", "wait", &heard_by_a_command.to_string()])
        .env("CLAUDE_CODE_SESSION_ID", SESSION)
        .output()
        .unwrap();
    assert!(waited.status.success(), "{waited:?}");
    assert_eq!(factory.told_at_a_start(SESSION, "compact"), "");

    let notes = factory.root.join("notes.txt");
    hold_open(&notes);
    let running = check(&mut mcp, 0);
    assert!(running.contains("is still running"), "{running}");
    let told = factory.told_at_a_start(SESSION, "compact");
    let job: i64 = told
        .strip_prefix("This session's job has_notes (job ")
        .and_then(|rest| rest.split(')').next())
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{told}"));
    let first_read =
        open_once_read(&notes, "the check has_notes", A_JOB_OPENS_ITS_PIPE_WITHIN).unwrap();
    std::fs::remove_file(&notes).unwrap();
    std::fs::write(&notes, "not yet\n").unwrap();
    drop(first_read);
    let waited = factory.factory(&["job", "wait", &job.to_string(), "--timeout", "30s"]);
    assert!(!waited.status.success(), "{waited:?}");
    let told = factory.told_at_a_start(SESSION, "compact");
    assert!(
        told.starts_with(&format!(
            "Ended since you last heard of it: the job has_notes (job {job}) failed"
        )),
        "{told}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn the_command_that_wakes_a_session_leaves_the_unit_to_the_lane_that_took_it_first() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    let notes = work_tree_asked(&asked).join("notes.txt");
    hold_open(&notes);
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));
    let mut answers_at_once = waits_on(json!(job));
    answers_at_once["wait_seconds"] = json!(0);
    let command = command_for_the_background(&mcp.answered("submit", answers_at_once));
    test_services::until("the unit waits for its job", || {
        factory.unit(id)["state"] == "waiting"
    });
    open_once_job_reads(&notes, job)
        .write_all(b"one\n")
        .unwrap();

    let scripted = Scripted::beside(&factory);
    let waits = test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let the lane go");
    scripted.write(
        "worker",
        &format!(
            r#"#!/bin/bash
set -eu
root=$(dirname "$0")
go="$root/go"
touch "$root/holds"
{waits}
rm notes.txt
echo done > notes.txt
eval "$WF_SUBMIT --outcome done --report 'wrote done'"
"#
        ),
    );
    let lane = scripted
        .lane(&factory, "--until-empty")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    test_services::until("a lane takes the unit", || {
        scripted.dir.join("holds").exists()
    });

    let woken = said_with(0, in_the_background(&factory, &command));
    std::fs::write(scripted.dir.join("go"), "").unwrap();
    let worked = lane.wait_with_output().unwrap();
    assert!(worked.status.success(), "{worked:?}");
    assert!(
        woken.contains(&format!("the job count_note_lines (job {job}) succeeded"))
            && woken.contains(&format!("unit {id} (Write done): "))
            && woken.contains(" it since ")
            && woken.contains("Leave it"),
        "{woken}"
    );
    assert!(!woken.contains("Call take"), "{woken}");

    let landed = said_with(0, in_the_background(&factory, &command));
    assert!(
        landed.contains("landed at") && !landed.contains("Call take"),
        "{landed}"
    );
}

#[test]
fn an_owners_refused_waits_says_which_condition_failed_and_leaves_the_unit_and_the_job_as_they_were()
 {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let mut unlocked = mcp_in(&checkout, Some(SESSION));

    let (refused, text) = mcp.call("submit", waits_on(json!(1)));
    assert!(refused, "{text}");
    assert!(
        text.contains("call take with a unit's id or key first"),
        "{text}"
    );

    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    hold_open(&work_tree_asked(&asked).join("notes.txt"));
    let no_job = json!({"outcome": "waits", "report": "then I read the count"});
    let (refused, text) = mcp.call("submit", no_job.clone());
    assert!(refused, "{text}");
    assert_eq!(
        text,
        format!(
            "{WAITS_REFUSED}it names no job: give the id of one as job. The jobs this session started for unit {id} at attempt 1: none."
        )
    );
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));
    for named in [json!(job + 100), json!("count_note_lines")] {
        let (refused, text) = mcp.call("submit", waits_on(named.clone()));
        assert!(refused, "{text}");
        assert_eq!(
            text,
            format!(
                "{WAITS_REFUSED}job {named} is not one this session started for unit {id} at attempt 1. The jobs this session started for unit {id} at attempt 1: {job}."
            )
        );
    }
    let (refused, text) = unlocked.call("submit", waits_on(json!(job)));
    assert!(refused, "{text}");
    assert!(
        text.starts_with("waits is refused: only the server that holds this session's lock"),
        "{text}"
    );
    for needs in [
        json!({"outcome": "needs", "report": "which word?"}),
        json!({"outcome": "needs", "report": "which word?", "job": job}),
    ] {
        let (refused, text) = mcp.call("submit", needs);
        assert!(refused, "{text}");
        assert_eq!(
            text,
            "needs is not offered to a session someone opened: ask the operator in the thread, and to walk away from the unit, submit hands_back"
        );
    }
    let (refused, text) = mcp.call(
        "submit",
        json!({"outcome": "hands_back", "report": "later", "job": job}),
    );
    assert!(refused, "{text}");
    assert!(text.contains("hands_back takes no job"), "{text}");

    let unit = factory.unit(id);
    assert_eq!(unit["state"], "claimed");
    assert_eq!(unit["holder"], format!("claude-session-{SESSION}"));
    let now = mcp.answered("job", json!({"id": job, "wait_seconds": 0}));
    assert!(now.contains("is still running"), "{now}");
}

#[test]
fn an_owners_waits_is_refused_when_the_units_prompt_offers_no_jobs() {
    let factory = Factory::new();
    let id = factory.add_unit("notes-without-jobs", "Write done");
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(!asked.contains("`waits`"), "{asked}");
    let (refused, text) = mcp.call("submit", waits_on(json!(1)));
    assert!(refused, "{text}");
    assert!(
        text.starts_with(&format!("{WAITS_REFUSED}its prompt offers no jobs")),
        "{text}"
    );
    assert_eq!(factory.unit(id)["state"], "claimed");
}

#[test]
fn an_owners_submit_of_waits_knows_the_jobs_the_units_earlier_prompts_started() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let waits = json!({"outcome": "waits", "report": "then I read the count"});

    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    let tree = work_tree_asked(&asked);
    let notes = tree.join("notes.txt");
    hold_open(&notes);
    let earlier = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));
    let keeps_it_reading = open_once_job_reads(&notes, earlier);
    std::fs::remove_file(&notes).unwrap();
    git(&tree, &["checkout", "-q", "--", "notes.txt"]);
    let asked = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "written", "wait_seconds": 60}),
    );
    assert!(asked.contains("The last try did not pass"), "{asked}");
    assert_eq!(work_tree_asked(&asked), tree);
    drop(keeps_it_reading);

    let (refused, text) = mcp.call("submit", waits_on(json!(earlier)));
    assert!(refused, "{text}");
    assert!(text.starts_with(WAITS_REFUSED), "{text}");
    assert!(
        text.contains(&format!(
            "the job count_note_lines (job {earlier}) was stopped: the session that started it submitted."
        )) && text.contains("start it again with `start_job`"),
        "{text}"
    );

    let (refused, text) = mcp.call("submit", waits.clone());
    assert!(refused, "{text}");
    assert!(text.starts_with(WAITS_REFUSED), "{text}");
    assert!(
        text.contains(&format!("started for unit {id} at attempt 1: {earlier}.")),
        "{text}"
    );

    hold_open(&notes);
    let again = job_started(&mcp.answered("start_job", json!({"name": "count_note_lines"})));
    let (refused, text) = mcp.call("submit", waits);
    assert!(refused, "{text}");
    assert!(
        text.contains(&format!(
            "started for unit {id} at attempt 1: {earlier}, {again}."
        )),
        "{text}"
    );
    assert_eq!(factory.unit(id)["state"], "claimed");
}

#[test]
fn a_unit_one_session_holds_is_refused_to_another_and_handing_it_back_does_not_count() {
    let (factory, id) = Factory::with_notes_to_write();
    let first_tree = factory.session_checkout("first");
    let second_tree = factory.session_checkout("second");
    let mut first = mcp_in(&first_tree, Some("first"));
    let mut second = mcp_in(&second_tree, Some("second"));
    first.answered("take", json!({"unit": id, "wait_seconds": 60}));

    let (refused, text) = second.call("take", json!({"unit": id}));
    assert!(refused, "{text}");
    assert!(
        text.starts_with(&format!("unit {id} (Write done) is not taken")),
        "{text}"
    );
    assert!(text.contains("claude-session-first"), "{text}");

    let (refused, text) = first.call("take", json!({"unit": "elsewhere"}));
    assert!(refused, "{text}");
    assert!(
        text.contains(&format!(
            "this session holds unit {id} (Write done) already"
        )),
        "{text}"
    );

    let ended = first.answered(
        "submit",
        json!({"outcome": "hands_back", "report": "not today", "wait_seconds": 60}),
    );
    assert!(ended.contains("This session holds no unit now"), "{ended}");
    let unit = factory.unit(id);
    assert_eq!(unit["state"], "queued");

    assert_eq!(
        factory.not_counted(id),
        [(
            1,
            String::from(
                "the session someone opened handed it back, which says nothing about the work"
            )
        )]
    );

    let asked = second.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    assert_eq!(factory.unit(id)["attempt"], 2);
}

#[test]
fn a_session_with_no_id_cannot_take_and_a_lapsed_lease_moves_the_unit_on() {
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("session");
    let mut nameless = mcp_in(&tree, None);
    assert!(
        nameless
            .instructions
            .contains("This session cannot take one of the factory's units"),
        "{}",
        nameless.instructions
    );
    let (refused, text) = nameless.call("take", json!({"unit": id}));
    assert!(refused, "{text}");
    assert!(
        text.contains("neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set")
            && text.contains("start the server from T3 Code, Claude Code or Codex"),
        "{text}"
    );
    drop(nameless);

    let mut mcp = mcp_in(&tree, Some(SESSION));
    mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    factory.lapse_lease(id);
    let (refused, text) = mcp.call("run_check", json!({"check": "says_done"}));
    assert!(refused, "{text}");
    assert!(
        text.contains(&format!(
            "This session no longer holds unit {id} (Write done): it moved on and is queued"
        )),
        "{text}"
    );
    let noted = factory.factory(&["tracker", "note", &id.to_string(), "looked at the notes"]);
    assert!(noted.status.success(), "{noted:?}");
    assert_eq!(
        mcp.call("run_check", json!({"check": "says_done"})),
        (true, text),
        "a note is not why the unit moved on"
    );
    assert_eq!(factory.unit(id)["state"], "queued");
}

#[test]
fn a_second_server_for_the_same_session_leaves_the_units_program_to_the_first() {
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("session");
    let mut first = mcp_in(&tree, Some(SESSION));
    let mut second = mcp_in(&tree, Some(SESSION));
    assert!(
        second
            .instructions
            .contains("This session's server cannot take a unit: another server for claude-session-a-session is running"),
        "{}",
        second.instructions
    );
    let (refused, text) = second.call("take", json!({"unit": id}));
    assert!(refused, "{text}");
    assert!(text.contains("take units through that one"), "{text}");
    let asked = first.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
}

#[test]
fn a_take_from_the_main_checkout_works_in_the_units_own_tree_and_leaves_main_as_it_was() {
    let (factory, id) = Factory::with_notes_to_write();
    commit_notes(&factory.root, "ahead of origin\n");
    let before = Checkout::dirtied(&factory.root);
    let mut mcp = mcp_in(&factory.root, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    let tree = work_tree_asked(&asked);
    assert_eq!(Checkout::of(&factory.root), before);
    commit_notes(&tree, "done\n");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    assert_eq!(factory.origin_notes(), "done");
    assert_eq!(Checkout::of(&factory.root), before);

    let next = factory.add_notes_titled("Write done again");
    let asked = mcp.answered("take", json!({"unit": next, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    assert_ne!(work_tree_asked(&asked), tree);
    assert_eq!(Checkout::of(&factory.root), before);
}

#[test]
fn a_unit_taken_after_another_was_handed_back_gets_a_work_tree_of_its_own() {
    let (factory, first) = Factory::with_notes_to_write();
    let second = factory.add_notes_titled("Write done again");
    let checkout = factory.session_checkout("session");
    let before = Checkout::dirtied(&checkout);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": first, "wait_seconds": 60}));
    let first_tree = work_tree_asked(&asked);
    commit_notes(&first_tree, "begun\n");
    mcp.answered(
        "submit",
        json!({"outcome": "hands_back", "report": "later", "wait_seconds": 60}),
    );
    let asked = mcp.answered("take", json!({"unit": second, "wait_seconds": 60}));
    let second_tree = work_tree_asked(&asked);
    assert_ne!(second_tree, first_tree);
    assert_eq!(
        std::fs::read_to_string(second_tree.join("notes.txt")).unwrap(),
        "not yet\n"
    );
    assert_eq!(Checkout::of(&checkout), before);
}

const THREAD: &str = "mcp:7a11f063-fd52-4237-8bf0-630c7ee0f8a9";
#[expect(
    clippy::disallowed_methods,
    reason = "T3 Code stamps the calls it records with the wall clock, so the test stamps its recording on it too"
)]
fn wall_clock() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

const T3_SAMPLE: &str = include_str!("../../../crates/lane/src/t3_recorded.jsonl");

fn t3_store_recording(home: &Path, before_take: jiff::Timestamp, after_take: jiff::Timestamp) {
    let store = home.join("userdata").join("statev2.sqlite");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(store).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS orchestration_v2_projection_turn_items (turn_item_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, ordinal INTEGER NOT NULL, type TEXT NOT NULL, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL)",
    )
    .unwrap();
    let mut taken = false;
    let mut submitted = false;
    for line in T3_SAMPLE.lines() {
        let mut item: Value = serde_json::from_str(line).unwrap();
        let started = if !taken {
            before_take
        } else if submitted {
            after_take + jiff::SignedDuration::from_hours(1)
        } else {
            after_take
        };
        taken |= item["toolName"] == "mcp__wf__take";
        submitted |= item["toolName"] == "mcp__wf__submit";
        item["startedAt"] = json!(started.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
        item["updatedAt"] = item["startedAt"].clone();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                item["id"].as_str().unwrap(),
                item["threadId"].as_str().unwrap(),
                item["ordinal"].as_i64().unwrap(),
                item["type"].as_str().unwrap(),
                item["updatedAt"].as_str().unwrap(),
                item.to_string()
            ],
        )
        .unwrap();
    }
}

#[test]
fn a_t3_threads_calls_while_it_held_the_unit_count_in_the_report_under_the_units_kind() {
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("thread");
    let t3_home = factory.root.parent().unwrap().join("t3");
    let mut mcp = mcp_with(
        &tree,
        &[
            ("T3CODE_THREAD_ID", THREAD),
            ("T3CODE_HOME", t3_home.to_str().unwrap()),
        ],
    );
    let before_take = wall_clock();
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    t3_store_recording(&t3_home, before_take, wall_clock());
    commit_notes(&work_tree_asked(&asked), "done\n");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    drop(mcp);

    let report = factory.factory(&["--json", "report", "tools"]);
    assert!(report.status.success(), "{report:?}");
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let notes = report["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|kind| kind["kind"] == "notes")
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(notes["sessions"], 1, "{notes}");
    let ended = factory.factory(&[
        "log",
        "--json",
        "--sql",
        "SELECT json_extract(fields, '$.tool_calls') AS calls, json_extract(fields, '$.thread') AS thread FROM event WHERE name = 'session.ended'",
    ]);
    let ended: Value = serde_json::from_slice(&ended.stdout).unwrap();
    assert_eq!(ended, json!([{"calls": 4, "thread": THREAD}]));
    assert_eq!(notes["calls"], 4, "{notes}");
    let tools: Vec<(&str, i64)> = notes["by_tool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            (
                tool["tool"].as_str().unwrap(),
                tool["calls"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        tools,
        [
            ("Bash", 2),
            ("mcp__wf__run_check", 1),
            ("mcp__wf__submit", 1)
        ]
    );
    assert_eq!(
        notes["before_first_edit"]["calls"]["median"], 1.0,
        "{notes}"
    );
}

#[test]
fn a_t3_thread_with_no_store_to_read_leaves_a_warning_and_its_unit_lands() {
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("thread");
    let t3_home = factory.root.parent().unwrap().join("no-t3");
    let mut mcp = mcp_with(
        &tree,
        &[
            ("T3CODE_THREAD_ID", THREAD),
            ("T3CODE_HOME", t3_home.to_str().unwrap()),
        ],
    );
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    commit_notes(&work_tree_asked(&asked), "done\n");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    drop(mcp);
    assert_eq!(factory.unit(id)["state"], "done");

    let logged = factory.factory(&[
        "log",
        "--json",
        "--sql",
        "SELECT level, json_extract(fields, '$.unit') AS unit, json_extract(fields, '$.why') AS why FROM event WHERE name = 'session.calls_not_copied'",
    ]);
    assert!(logged.status.success(), "{logged:?}");
    let rows: Value = serde_json::from_slice(&logged.stdout).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["unit"], id);
    assert!(
        rows[0]["why"]
            .as_str()
            .unwrap()
            .contains("is not there: T3 Code may keep it elsewhere now"),
        "{rows:?}"
    );
    let tools = factory.factory(&["--json", "report", "tools"]);
    let tools: Value = serde_json::from_slice(&tools.stdout).unwrap();
    assert_eq!(tools["kinds"], json!([]), "{tools}");
}

fn claude_transcript(config: &Path, checkout: &Path, calls: &[(&str, Value, jiff::Timestamp)]) {
    let mut worker = wf::ClaudeCode::new("a-model");
    worker.projects_dir = Some(config.join("projects"));
    let path = worker
        .transcript(SESSION, &checkout.join("src/deep"))
        .unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: Vec<String> = calls
        .iter()
        .map(|(tool, input, at)| {
            json!({
                "type": "assistant",
                "isSidechain": false,
                "sessionId": SESSION,
                "timestamp": at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
                "message": {"content": [{"type": "tool_use", "name": tool, "input": input}]}
            })
            .to_string()
        })
        .collect();
    std::fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
}

fn take_and_land_notes(
    factory: &Factory,
    vars: &[(&str, &str)],
    checkout: &Path,
    record: impl FnOnce(jiff::Timestamp, jiff::Timestamp),
) -> i64 {
    let id = factory.add_notes();
    let mut mcp = mcp_with(checkout, vars);
    let before_take = wall_clock();
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    record(before_take, wall_clock());
    commit_notes(&work_tree_asked(&asked), "done\n");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    drop(mcp);
    assert_eq!(factory.unit(id)["state"], "done");
    id
}

const CALLS_STILL_COPIED: &str = "
SELECT COUNT(*) FROM event AS closed WHERE closed.name = 'mcp.owner_session_ended' AND NOT EXISTS (
  SELECT 1 FROM event AS copied
  WHERE copied.name IN ('owner_session.ended', 'owner_session.calls_not_copied')
    AND json_extract(copied.fields, '$.subagent') IS NULL
    AND copied.id > closed.id
    AND json_extract(copied.fields, '$.owner_session') = json_extract(closed.fields, '$.owner_session'))";

fn waits_until_calls_are_copied(factory: &Factory) {
    let log = rusqlite::Connection::open(factory.root.join(".wf").join("log.db")).unwrap();
    for _ in 0..300 {
        let still: i64 = log
            .query_row(CALLS_STILL_COPIED, [], |row| row.get(0))
            .unwrap();
        if still == 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the calls of a session whose server ended were not copied within 30s");
}

fn logged(factory: &Factory, sql: &str) -> Value {
    waits_until_calls_are_copied(factory);
    let logged = factory.factory(&["log", "--json", "--sql", sql]);
    assert!(logged.status.success(), "{logged:?}");
    serde_json::from_slice(&logged.stdout).unwrap()
}

#[test]
fn a_claude_code_sessions_calls_while_it_held_the_unit_count_in_the_report_under_the_units_kind() {
    let factory = Factory::new();
    let checkout = factory.session_checkout("session");
    let config = factory.root.parent().unwrap().join("claude");
    let token = format!("ghp_{}", "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
    take_and_land_notes(
        &factory,
        &[
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            ("CLAUDE_CONFIG_DIR", config.to_str().unwrap()),
        ],
        &checkout,
        |before_take, after_take| {
            claude_transcript(
                &config,
                &checkout,
                &[
                    ("Bash", json!({"command": "git log"}), before_take),
                    ("mcp__wf__take", json!({}), before_take),
                    (
                        "Bash",
                        json!({"command": format!("cat notes.txt # {token} read")}),
                        after_take,
                    ),
                    ("Edit", json!({"file_path": "notes.txt"}), after_take),
                    ("mcp__wf__submit", json!({"outcome": "done"}), after_take),
                ],
            );
        },
    );

    let report = factory.factory(&["--json", "report", "tools"]);
    assert!(report.status.success(), "{report:?}");
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let kinds = report["kinds"].as_array().unwrap();
    assert_eq!(kinds.len(), 1, "{report}");
    assert_eq!(kinds[0]["kind"], "notes", "{report}");
    assert_eq!(kinds[0]["sessions"], 1, "{report}");
    assert_eq!(kinds[0]["calls"], 3, "{report}");
    assert_eq!(
        logged(
            &factory,
            "SELECT json_extract(fields, '$.tool') AS tool, json_extract(fields, '$.session') AS session FROM event WHERE name = 'session.tool' ORDER BY json_extract(fields, '$.n')",
        ),
        json!([
            {"tool": "Bash", "session": SESSION},
            {"tool": "Edit", "session": SESSION},
            {"tool": "mcp__wf__submit", "session": SESSION},
        ])
    );
    assert_eq!(
        logged(
            &factory,
            "SELECT json_extract(fields, '$.input') AS ran FROM event WHERE name = 'session.tool' AND json_extract(fields, '$.tool') = 'Bash'",
        ),
        json!([{"ran": "cat notes.txt # (hidden) read"}])
    );
}

#[test]
fn a_claude_code_session_with_no_transcript_leaves_a_warning_and_its_unit_lands() {
    let factory = Factory::new();
    let checkout = factory.session_checkout("session");
    let config = factory.root.parent().unwrap().join("claude");
    std::fs::create_dir_all(config.join("projects")).unwrap();
    let id = take_and_land_notes(
        &factory,
        &[
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            ("CLAUDE_CONFIG_DIR", config.to_str().unwrap()),
        ],
        &checkout,
        |_, _| {},
    );
    let warned = logged(
        &factory,
        "SELECT json_extract(fields, '$.unit') AS unit, json_extract(fields, '$.session') AS session, json_extract(fields, '$.why') AS why FROM event WHERE name = 'session.calls_not_copied'",
    );
    let warned = warned.as_array().unwrap();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0]["unit"], id);
    assert_eq!(warned[0]["session"], SESSION);
    let why = warned[0]["why"].as_str().unwrap();
    assert!(
        why.contains(&format!("has the transcript {SESSION}.jsonl")),
        "{why}"
    );
}

#[test]
fn a_t3_thread_with_a_claude_code_session_id_too_has_its_calls_read_from_t3s_store() {
    let factory = Factory::new();
    let checkout = factory.session_checkout("thread");
    let home = factory.root.parent().unwrap().join("home");
    take_and_land_notes(
        &factory,
        &[
            ("T3CODE_THREAD_ID", THREAD),
            ("T3CODE_HOME", home.to_str().unwrap()),
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            ("CLAUDE_CONFIG_DIR", home.to_str().unwrap()),
        ],
        &checkout,
        |before_take, after_take| {
            t3_store_recording(&home, before_take, after_take);
            claude_transcript(
                &home,
                &checkout,
                &[("mcp__wf__submit", json!({}), after_take)],
            );
        },
    );
    assert_eq!(
        logged(
            &factory,
            "SELECT COUNT(*) AS calls, COUNT(json_extract(fields, '$.thread')) AS from_the_thread FROM event WHERE name = 'session.tool'",
        ),
        json!([{"calls": 4, "from_the_thread": 4}])
    );
}

struct ClaudeSession {
    factory: Factory,
    checkout: PathBuf,
    config: PathBuf,
    calls: Vec<(&'static str, Value, jiff::Timestamp)>,
}

impl ClaudeSession {
    fn new() -> ClaudeSession {
        let factory = Factory::new();
        ClaudeSession {
            checkout: factory.session_checkout("session"),
            config: factory.root.parent().unwrap().join("claude"),
            factory,
            calls: Vec::new(),
        }
    }

    fn server(&self) -> Mcp {
        mcp_with(
            &self.checkout,
            &[
                ("CLAUDE_CODE_SESSION_ID", SESSION),
                ("CLAUDE_CONFIG_DIR", self.config.to_str().unwrap()),
            ],
        )
    }

    fn calls(&mut self, tool: &'static str, input: Value) {
        self.calls.push((tool, input, wall_clock()));
        claude_transcript(&self.config, &self.checkout, &self.calls);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    fn runs(&mut self, command: &str) {
        self.calls("Bash", json!({"command": command}));
    }

    fn takes(&mut self, mcp: &mut Mcp, unit: i64) -> PathBuf {
        self.calls("mcp__wf__take", json!({"unit": unit}));
        let asked = mcp.answered("take", json!({"unit": unit, "wait_seconds": 60}));
        work_tree_asked(&asked)
    }

    fn submits(&mut self, mcp: &mut Mcp, tree: &Path) {
        commit_notes(tree, "done\n");
        self.calls("mcp__wf__submit", json!({"outcome": "done"}));
        let ended = mcp.answered(
            "submit",
            json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
        );
        assert!(ended.contains("landed"), "{ended}");
    }

    fn owners_commands(&self) -> Value {
        logged(
            &self.factory,
            "SELECT json_extract(fields, '$.input') AS ran FROM event WHERE name = 'owner_session.tool' AND json_extract(fields, '$.tool') = 'Bash' ORDER BY id",
        )
    }
}

fn sessions_and_calls_by_kind(factory: &Factory) -> Value {
    waits_until_calls_are_copied(factory);
    let report = factory.factory(&["--json", "report", "tools"]);
    assert!(report.status.success(), "{report:?}");
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    report["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| json!([kind["kind"], kind["sessions"], kind["calls"]]))
        .collect()
}

#[test]
fn a_claude_code_session_that_took_no_unit_has_its_calls_in_the_report_once_its_server_ends() {
    let mut session = ClaudeSession::new();
    session.runs("git fetch");
    let mcp = session.server();
    session.runs("git log");
    let notes = session.checkout.join("notes.txt");
    session.calls("Read", json!({"file_path": notes}));
    session.runs("cat notes.txt");
    assert_eq!(sessions_and_calls_by_kind(&session.factory), json!([]));
    mcp.end();

    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["owner-session", 1, 3]]),
        "the call before the server started is not its to copy"
    );
    let report = session.factory.factory(&["--json", "report", "tools"]);
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(
        report["kinds"][0]["reads"][0]["shape"], "notes.txt",
        "reads are relative to the session's checkout: {report}"
    );
    assert_eq!(
        logged(
            &session.factory,
            "SELECT json_extract(fields, '$.holder') AS holder, json_extract(fields, '$.tool_calls') AS calls FROM event WHERE name = 'owner_session.ended'",
        ),
        json!([{"holder": format!("claude-session-{SESSION}"), "calls": 3}])
    );
}

fn subagents_file(session: &ClaudeSession, id: &str) -> PathBuf {
    let mut worker = wf::ClaudeCode::new("a-model");
    worker.projects_dir = Some(session.config.join("projects"));
    let transcript = worker
        .transcript(SESSION, &session.checkout.join("src/deep"))
        .unwrap();
    let folder = transcript.with_extension("").join("subagents");
    std::fs::create_dir_all(&folder).unwrap();
    folder.join(format!("agent-{id}.jsonl"))
}

fn subagent_runs(session: &ClaudeSession, (id, agent_type): (&str, &str), command: &str) {
    let path = subagents_file(session, id);
    std::fs::write(
        path.with_extension("meta.json"),
        json!({"agentType": agent_type, "description": "a task"}).to_string(),
    )
    .unwrap();
    let line = json!({
        "type": "assistant", "isSidechain": true, "agentId": id, "sessionId": SESSION,
        "timestamp": wall_clock().strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": command}}]}
    });
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
}

#[test]
fn a_sessions_subagents_have_their_calls_logged_once_under_its_unit_or_it_and_reported_beside_it() {
    let mut session = ClaudeSession::new();
    let (explorer, helper) = (("a1", "Explore"), ("b2", "general-purpose"));
    let id = session.factory.add_notes();
    let mut mcp = session.server();
    session.runs("git log");
    subagent_runs(&session, explorer, "git status");
    let tree = session.takes(&mut mcp, id);
    session.runs("cat notes.txt");
    subagent_runs(&session, explorer, "git diff");
    subagent_runs(&session, helper, "just check");
    session.submits(&mut mcp, &tree);
    subagent_runs(&session, helper, "git fetch");
    std::fs::create_dir(subagents_file(&session, "broken")).unwrap();
    mcp.end();

    assert_eq!(
        logged(
            &session.factory,
            "SELECT name, json_extract(fields, '$.subagent') AS subagent, json_extract(fields, '$.subagent_type') AS type, json_extract(fields, '$.input') AS ran FROM event WHERE name IN ('session.tool', 'owner_session.tool') AND json_extract(fields, '$.tool') = 'Bash' ORDER BY id",
        ),
        json!([
            {"name": "session.tool", "subagent": null, "type": null, "ran": "cat notes.txt"},
            {"name": "session.tool", "subagent": "a1", "type": "Explore", "ran": "git diff"},
            {"name": "session.tool", "subagent": "b2", "type": "general-purpose", "ran": "just check"},
            {"name": "owner_session.tool", "subagent": null, "type": null, "ran": "git log"},
            {"name": "owner_session.tool", "subagent": "a1", "type": "Explore", "ran": "git status"},
            {"name": "owner_session.tool", "subagent": "b2", "type": "general-purpose", "ran": "git fetch"},
        ])
    );
    assert_eq!(
        logged(
            &session.factory,
            "SELECT level, name, json_extract(fields, '$.subagent') AS subagent FROM event WHERE name LIKE '%calls_not_copied'",
        ),
        json!([{"level": "WARN", "name": "owner_session.calls_not_copied", "subagent": "broken"}])
    );
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["notes", 1, 2], ["owner-session", 1, 2], ["subagent", 4, 4]])
    );
    let report = session.factory.factory(&["--json", "report", "tools"]);
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    for kind in &report["kinds"].as_array().unwrap()[..2] {
        assert_eq!(kind["calls_per_session"]["median"], 2.0, "{kind}");
        assert_eq!(
            kind["their_subagents"],
            json!({"subagents": 2, "calls": 2, "calls_by_type": {"Explore": 1, "general-purpose": 1}})
        );
    }
    let text = session.factory.factory(&["report", "tools"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("beside these, their 2 subagents made 2 tool calls (Explore 1, general-purpose 1), listed under kind subagent"),
        "{text}"
    );
}

#[test]
fn a_session_closed_after_the_store_moved_under_it_has_its_calls_in_the_report() {
    let mut session = ClaudeSession::new();
    let mut mcp = session.server();
    session.runs("git log");
    let state =
        rusqlite::Connection::open(session.factory.root.join(".wf").join("state.db")).unwrap();
    let version: i64 = state
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    state
        .pragma_update(None, "user_version", version + 1)
        .unwrap();
    drop(mcp.stdin.take());
    let status = mcp.child.wait().unwrap();
    assert_eq!(status.code(), Some(75), "{status:?}");
    state.pragma_update(None, "user_version", version).unwrap();

    assert_eq!(session.owners_commands(), json!([{"ran": "git log"}]));
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["owner-session", 1, 1]])
    );
}

#[test]
fn a_session_that_went_on_after_its_submit_has_each_call_once_under_the_unit_or_the_owner() {
    let mut session = ClaudeSession::new();
    let id = session.factory.add_notes();
    let mut mcp = session.server();
    session.runs("git log");
    let tree = session.takes(&mut mcp, id);
    session.runs("cat notes.txt");
    session.submits(&mut mcp, &tree);
    session.runs("git status");
    session.runs("git diff");
    mcp.end();

    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["notes", 1, 2], ["owner-session", 1, 4]])
    );
    assert_eq!(
        session.owners_commands(),
        json!([{"ran": "git log"}, {"ran": "git status"}, {"ran": "git diff"}])
    );
}

#[test]
fn two_servers_for_one_session_in_turn_log_each_call_once() {
    let mut session = ClaudeSession::new();
    for command in ["git log", "git status"] {
        let mcp = session.server();
        session.runs(command);
        mcp.end();
    }
    assert_eq!(
        session.owners_commands(),
        json!([{"ran": "git log"}, {"ran": "git status"}])
    );
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["owner-session", 1, 2]])
    );
}

#[test]
fn of_two_servers_running_at_once_for_one_session_only_the_one_with_its_lock_copies_its_calls() {
    let mut session = ClaudeSession::new();
    let first = session.server();
    let second = session.server();
    session.runs("git log");
    second.end();
    first.end();
    assert_eq!(session.owners_commands(), json!([{"ran": "git log"}]));
}

#[test]
fn a_unit_held_when_a_server_ends_leaves_its_calls_to_the_submit_through_the_next_server() {
    let mut session = ClaudeSession::new();
    let id = session.factory.add_notes();
    let mut first = session.server();
    session.runs("git log");
    let tree = session.takes(&mut first, id);
    session.runs("cat notes.txt");
    first.end();
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["owner-session", 1, 2]])
    );

    let mut second = session.server();
    second.answered("take", json!({"wait_seconds": 60}));
    session.submits(&mut second, &tree);
    second.end();
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["notes", 1, 2], ["owner-session", 1, 2]])
    );
}

#[test]
fn a_unit_held_when_the_store_moves_stays_the_sessions_and_its_next_submit_lands_it() {
    let mut session = ClaudeSession::new();
    let id = session.factory.add_notes();
    let mut mcp = session.server();
    session.runs("git log");
    let tree = session.takes(&mut mcp, id);
    session.runs("cat notes.txt");
    let store = MovedStore::of(&session.factory.root.join(".wf"));
    store.has_a_newer_build();
    store.moves();
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(
        mcp.child.try_wait().unwrap().is_none(),
        "the server stays up while its unit's program finds the store moved"
    );
    commit_notes(&tree, "done\n");
    session.calls("mcp__wf__submit", json!({"outcome": "done"}));
    mcp.next_id += 1;
    let submit = json!({"name": "submit", "arguments": {"outcome": "done", "report": "wrote done", "wait_seconds": 120}});
    mcp.send(
        &json!({"jsonrpc": "2.0", "id": mcp.next_id, "method": "tools/call", "params": submit}),
    );
    let mut lines = [String::new(), String::new()];
    for line in &mut lines {
        mcp.stdout.read_line(line).unwrap();
    }
    assert!(
        lines[0].contains("notifications/tools/list_changed"),
        "{lines:?}"
    );
    assert!(lines[1].contains("landed"), "{lines:?}");
    assert_eq!(session.factory.unit(id)["state"], "done");
    mcp.end();
    assert_eq!(
        sessions_and_calls_by_kind(&session.factory),
        json!([["notes", 1, 2], ["owner-session", 1, 2]]),
        "each call is counted once, by the server before the move or the one after it"
    );
}

#[test]
fn a_t3_thread_that_took_no_unit_has_its_calls_in_the_report_once_its_server_ends() {
    let factory = Factory::new();
    let checkout = factory.session_checkout("thread");
    let home = factory.root.parent().unwrap().join("t3");
    let mcp = mcp_with(
        &checkout,
        &[
            ("T3CODE_THREAD_ID", THREAD),
            ("T3CODE_HOME", home.to_str().unwrap()),
        ],
    );
    let now = wall_clock();
    t3_store_recording(&home, now - jiff::SignedDuration::from_hours(1), now);
    std::thread::sleep(std::time::Duration::from_millis(5));
    mcp.end();
    assert_eq!(
        sessions_and_calls_by_kind(&factory),
        json!([["owner-session", 1, 4]])
    );
    assert_eq!(
        logged(
            &factory,
            "SELECT DISTINCT json_extract(fields, '$.holder') AS holder FROM event WHERE name = 'owner_session.tool'",
        ),
        json!([{"holder": format!("t3-thread-{THREAD}")}])
    );
}

#[test]
fn a_server_with_no_session_id_logs_once_that_it_had_nothing_to_read() {
    let factory = Factory::new();
    let checkout = factory.session_checkout("session");
    mcp_in(&checkout, None).end();
    let why = logged(
        &factory,
        "SELECT json_extract(fields, '$.why') AS why FROM event WHERE name LIKE 'owner_session.%'",
    );
    assert_eq!(why.as_array().unwrap().len(), 1, "{why}");
    assert!(
        why[0]["why"]
            .as_str()
            .unwrap()
            .starts_with("it had nothing to read"),
        "{why}"
    );
}

#[test]
fn an_owners_session_whose_unit_another_build_began_hears_at_its_next_take_that_it_was_handed_back_uncounted()
 {
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("session");
    let mut mcp = mcp_in(&tree, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    mcp.kill();
    let db = rusqlite::Connection::open(factory.root.join(".wf").join("state.db")).unwrap();
    let older = "0".repeat(64);
    db.execute_batch("DROP TRIGGER effect_keeps_its_build;")
        .unwrap();
    let changed = db
        .execute(
            "UPDATE effect SET build = ?1, input = json_set(input, '$.prompt', 'what an older build asked') WHERE kind = 'session'",
            [&older],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);
    let mut mcp = mcp_in(&tree, Some(SESSION));
    let picked_up = mcp.answered("take", json!({"wait_seconds": 60}));
    assert!(
        picked_up.contains(&format!("unit {id} at attempt 1: from_another_build")),
        "{picked_up}"
    );
    assert!(
        picked_up.contains(&format!("was begun by wf build {}", &older[..12])),
        "{picked_up}"
    );
    assert!(
        picked_up.contains("handed back without counting"),
        "{picked_up}"
    );
    assert!(
        picked_up.contains("This session holds no unit now"),
        "{picked_up}"
    );
    assert_eq!(factory.unit(id)["state"], "queued");
    let not_counted = factory.not_counted(id);
    assert_eq!(not_counted.len(), 1, "{not_counted:?}");
    assert!(
        not_counted[0].1.contains("what an older build asked"),
        "{not_counted:?}"
    );
}

const HOLDS_TAKES: (&str, &str) = ("TOOL_FACTORY_HOLDS_TAKES", "1");

fn usage_read(path: &Path, used_percent: u32) -> jiff::Timestamp {
    let now = wall_clock();
    let resets_at = now + jiff::SignedDuration::from_hours(2);
    std::fs::write(
        path,
        json!({"five_hour": {
            "used_percent": used_percent, "resets_at": resets_at.to_string(), "read_at": now.to_string()
        }})
        .to_string(),
    )
    .unwrap();
    resets_at
}

fn mcp_reading(tree: &Path, usage: &Path, setting: Option<(&str, &str)>) -> Mcp {
    let mut vars = vec![
        ("CLAUDE_CODE_SESSION_ID", SESSION),
        ("WF_USAGE_FILE", usage.to_str().unwrap()),
    ];
    vars.extend(setting);
    mcp_with(tree, &vars)
}

#[test]
fn a_factory_that_holds_takes_refuses_one_while_its_lanes_are_paused_and_claims_once_there_is_room()
{
    let (factory, id) = Factory::with_notes_to_write();
    let tree = factory.session_checkout("session");
    let usage = factory.root.parent().unwrap().join("usage.json");
    let mut mcp = mcp_reading(&tree, &usage, Some(HOLDS_TAKES));

    let resets_at = usage_read(&usage, 95);
    let (refused, text) = mcp.call("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(refused, "{text}");
    assert!(
        text.starts_with(&format!("unit {id} is not taken")),
        "{text}"
    );
    assert!(text.contains("5% of the 5-hour window is left"), "{text}");
    assert!(text.contains(&format!("until {resets_at}")), "{text}");
    let unit = factory.unit(id);
    assert_eq!(unit["state"], "queued");
    assert_eq!(unit["attempt"], 0);
    assert_eq!(factory.not_counted(id), []);

    usage_read(&usage, 50);
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    assert_eq!(factory.unit(id)["attempt"], 1);
}

#[test]
fn a_session_that_took_its_unit_before_the_pause_checks_submits_and_lands_it() {
    let (factory, id) = Factory::with_notes_to_write();
    let next = factory.add_notes_titled("Write done again");
    let tree = factory.session_checkout("session");
    let usage = factory.root.parent().unwrap().join("usage.json");
    usage_read(&usage, 50);
    let mut mcp = mcp_reading(&tree, &usage, Some(HOLDS_TAKES));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));

    usage_read(&usage, 95);
    let stands = mcp.answered("take", json!({"wait_seconds": 60}));
    assert!(stands.contains("Write the word done"), "{stands}");
    let named = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(named.contains("Write the word done"), "{named}");
    commit_notes(&work_tree_asked(&asked), "done\n");
    let checked = mcp.answered(
        "run_check",
        json!({"check": "says_done", "wait_seconds": 60}),
    );
    assert!(checked.contains("passed"), "{checked}");
    let ended = mcp.answered(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    assert_eq!(factory.unit(id)["state"], "done");
    assert_eq!(factory.origin_notes(), "done");

    let (refused, text) = mcp.call("take", json!({"unit": next}));
    assert!(refused, "{text}");
    assert_eq!(factory.unit(next)["state"], "queued");
}

#[test]
fn a_take_is_not_held_with_the_setting_off_or_with_no_usage_file() {
    for (setting, used) in [(None, Some(95)), (Some(HOLDS_TAKES), None)] {
        let factory = Factory::new();
        let id = factory.add_notes();
        let tree = factory.session_checkout("session");
        let usage = factory.root.parent().unwrap().join("usage.json");
        if let Some(used) = used {
            usage_read(&usage, used);
        }
        let mut mcp = mcp_reading(&tree, &usage, setting);
        let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
        assert!(asked.contains("Write the word done"), "{asked}");
        assert_eq!(factory.unit(id)["state"], "claimed");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn a_child_started_while_its_parents_server_is_down_leaves_the_unit_to_the_parents_next_server() {
    the_unit_stays_with_the_parent_of(&[("CLAUDE_CODE_SESSION_ID", "a-child")]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn a_child_whose_server_knows_no_session_leaves_the_unit_to_the_parents_next_server_too() {
    the_unit_stays_with_the_parent_of(&[]);
}

fn the_unit_stays_with_the_parent_of(childs_own: &[(&str, &str)]) {
    const THREADS: (&str, &str) = ("T3CODE_THREAD_ID", THREAD);
    let factory = Factory::new();
    let held = factory.add_notes();
    let free = factory.add_notes_titled("Write done too");
    let checkout = factory.session_checkout("session");
    let parents = [THREADS, ("CLAUDE_CODE_SESSION_ID", SESSION)];
    let mut first = mcp_with(&checkout, &parents);
    first.answered("take", json!({"unit": held, "wait_seconds": 60}));
    first.kill();

    let below = ["-c", "\"$@\"; exit", "sh", FACTORY];
    let mut child = mcp_run_by("sh", &below, &checkout, &[&[THREADS], childs_own].concat());
    assert!(
        !child.instructions.contains("This session holds unit"),
        "{}",
        child.instructions
    );
    for asked in [json!({}), json!({"unit": free}), json!({"unit": held})] {
        let (refused, text) = child.call("take", asked);
        assert!(refused, "{text}");
        assert!(
            text.contains(&format!(
                "another session, {SESSION}, started this one, and taking a unit belongs to that session"
            )),
            "{text}"
        );
    }
    let (refused, text) = child.call("submit", json!({"outcome": "hands_back", "report": "no"}));
    assert!(refused, "{text}");

    let mut next = mcp_with(&checkout, &parents);
    assert!(
        next.instructions
            .contains(&format!("This session holds unit {held}")),
        "{}",
        next.instructions
    );
    child.end();
    let asked = next.answered("take", json!({"wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    assert_eq!(factory.unit(held)["holder"], format!("t3-thread-{THREAD}"));
    assert_eq!(factory.unit(free)["state"], "queued");
}

const CODEX_THREAD: &str = "01900000-0000-7000-8000-000000000001";
const ANOTHER_CODEX_THREAD: &str = "01900000-0000-7000-8000-000000000002";

fn as_codex_0_179_0_calls(thread: &str, tool: &str, arguments: Value) -> Value {
    json!({"name": tool, "arguments": arguments, "_meta": {"threadId": thread}})
}

impl Mcp {
    fn in_codex(&mut self, thread: &str, tool: &str, arguments: Value) -> (bool, String) {
        self.answer(as_codex_0_179_0_calls(thread, tool, arguments))
    }

    fn answered_in_codex(&mut self, tool: &str, arguments: Value) -> String {
        let (refused, text) = self.in_codex(CODEX_THREAD, tool, arguments);
        assert!(!refused, "{tool}: {text}");
        text
    }
}

#[test]
fn a_codex_thread_takes_a_unit_and_lands_it_through_the_server_that_replaced_the_first() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut first = mcp_in(&checkout, None);
    let asked = first.answered_in_codex("take", json!({"unit": id, "wait_seconds": 60}));
    assert!(asked.contains("Write the word done"), "{asked}");
    let holder = factory.unit(id)["holder"].as_str().unwrap().to_owned();
    assert_eq!(holder, format!("codex-thread-{CODEX_THREAD}"));
    assert!(lane::held_by_a_session(&holder));
    first.kill();

    commit_notes(&work_tree_asked(&asked), "done\n");
    let mut next = mcp_in(&checkout, None);
    let ended = next.answered_in_codex(
        "submit",
        json!({"outcome": "done", "report": "wrote done", "wait_seconds": 120}),
    );
    assert!(ended.contains("landed"), "{ended}");
    assert_eq!(factory.origin_notes(), "done");
    next.end();
    let why = logged(
        &factory,
        "SELECT DISTINCT json_extract(fields, '$.why') AS why FROM event WHERE name IN ('session.calls_not_copied', 'owner_session.calls_not_copied')",
    );
    assert_eq!(
        why,
        json!([{"why": "it is a session in plain Codex, and wf does not read Codex's own record of its calls"}])
    );
}

#[test]
fn a_codex_thread_reaches_its_job_after_a_restart_and_another_thread_does_not() {
    let factory = Factory::new();
    let mut first = mcp_in(&factory.root, None);
    let slow = job_started(&first.answered_in_codex("start_job", json!({"name": "count_slowly"})));
    first.kill();
    let look = json!({"id": slow, "wait_seconds": 0});

    let mut anothers = mcp_in(&factory.root, None);
    let (refused, text) = anothers.in_codex(ANOTHER_CODEX_THREAD, "job", look.clone());
    assert!(refused, "{text}");
    anothers.end();

    let mut next = mcp_in(&factory.root, None);
    let now = next.answered_in_codex("job", look);
    assert!(now.contains("is still running"), "{now}");
    next.end();
    let listed = factory.factory(&["--json", "job", "list"]);
    let jobs: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_ne!(
        jobs[0]["state"], "running",
        "the end of the session stops it: {jobs}"
    );
}

#[test]
fn a_thread_id_in_the_environment_names_the_session_whatever_its_calls_say() {
    let factory = Factory::new();
    for (var, holder) in [
        (("T3CODE_THREAD_ID", THREAD), format!("t3-thread-{THREAD}")),
        (
            ("CLAUDE_CODE_SESSION_ID", SESSION),
            format!("claude-session-{SESSION}"),
        ),
    ] {
        let id = factory.add_notes();
        let mut mcp = mcp_with(&factory.root, &[var]);
        mcp.answered_in_codex("take", json!({"unit": id, "wait_seconds": 60}));
        assert_eq!(factory.unit(id)["holder"], holder);
        let (_, again) = mcp.in_codex(ANOTHER_CODEX_THREAD, "take", json!({}));
        assert!(again.contains("Write the word done"), "{again}");
    }
}

#[test]
fn a_second_codex_thread_on_one_connection_gets_neither_the_unit_nor_the_jobs_of_the_first() {
    let factory = Factory::new();
    let [held, free] = ["held", "free"].map(|title| factory.add_notes_titled(title));
    let mut mcp = mcp_in(&factory.root, None);
    let asked = mcp.answered_in_codex("take", json!({"unit": held, "wait_seconds": 60}));
    hold_open(&work_tree_asked(&asked).join("notes.txt"));
    let job = job_started(&mcp.answered_in_codex("start_job", json!({"name": "count_note_lines"})));
    for (tool, arguments) in [
        ("take", json!({})),
        ("take", json!({"unit": free})),
        ("submit", json!({"outcome": "hands_back", "report": "no"})),
        ("start_job", json!({"name": "count_note_lines"})),
        ("job", json!({"id": job, "wait_seconds": 0})),
        ("run_check", json!({"check": "says_done"})),
    ] {
        let (refused, text) = mcp.in_codex(ANOTHER_CODEX_THREAD, tool, arguments);
        assert!(
            refused
                && text.contains(&format!("from the Codex thread {ANOTHER_CODEX_THREAD}"))
                && text.contains(&format!("works for the thread {CODEX_THREAD}")),
            "{tool}: {text}"
        );
    }
    let (refused, text) = mcp.in_codex(
        ANOTHER_CODEX_THREAD,
        "past_answers",
        json!({"words": "ending"}),
    );
    assert!(!refused, "{text}");
    assert_eq!(factory.unit(free)["state"], "queued");
    let holder = &factory.unit(held)["holder"];
    assert_eq!(*holder, format!("codex-thread-{CODEX_THREAD}"));
    mcp.answered_in_codex("job", json!({"id": job, "wait_seconds": 0}));
}

#[test]
fn a_server_that_takes_over_works_for_the_codex_thread_of_the_one_before() {
    let factory = Factory::new();
    let mut mcp = mcp_in(&factory.root, None);
    let slow = job_started(&mcp.answered_in_codex("start_job", json!({"name": "count_slowly"})));
    let store = MovedStore::of(&factory.root.join(".wf"));
    store.has_a_newer_build();
    store.moves();
    mcp.next_id += 1;
    let look = as_codex_0_179_0_calls(
        ANOTHER_CODEX_THREAD,
        "job",
        json!({"id": slow, "wait_seconds": 0}),
    );
    mcp.send(&json!({"jsonrpc": "2.0", "id": mcp.next_id, "method": "tools/call", "params": look}));
    let mut lines = [String::new(), String::new()];
    for line in &mut lines {
        mcp.stdout.read_line(line).unwrap();
    }
    assert!(
        lines[1].contains(&format!("works for the thread {CODEX_THREAD}")),
        "{lines:?}"
    );
    mcp.answered_in_codex("job", json!({"id": slow, "wait_seconds": 0}));
}

#[test]
fn a_resumed_codex_session_hears_of_its_unit_and_job_before_and_after_its_next_server_starts() {
    let (factory, unit) = Factory::with_notes_to_write();
    let mut mcp = mcp_in(&factory.root, None);
    mcp.answered_in_codex("take", json!({"unit": unit, "wait_seconds": 60}));
    let slow = job_started(&mcp.answered_in_codex("start_job", json!({"name": "count_slowly"})));
    mcp.kill();
    let resumes = factory.root.parent().unwrap().join("resumes.json");
    std::fs::write(
        &resumes,
        factory.start_event(CODEX_THREAD, "resume").to_string(),
    )
    .unwrap();
    let codex = Codex::in_the_checkout_of(&factory);
    let hears_of_both = |when: &str| {
        let hook = format!("\"$FACTORY\" hook codex <{}", resumes.display());
        let told = text_for_the_agent(&codex.runs(&hook));
        assert!(
            told.contains(&format!("This session holds unit {unit} ")),
            "{when}: {told}"
        );
        assert_eq!(job_named_in(&told), slow, "{when}: {told}");
    };
    hears_of_both("no server runs");

    let mut server = ServerInCodex::started_by(&codex);
    let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "codex", "version": "0.179.0"}});
    let greeted = server.answers(1, "initialize", &hello);
    assert!(greeted["serverInfo"].is_object(), "{greeted}");
    hears_of_both("its server had no call yet");
}

#[test]
fn a_call_to_job_is_answered_while_an_owners_submit_waits_for_its_units_program() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let job = job_started(&mcp.answered("start_job", json!({"name": "count_notes"})));
    mcp.answered("job", json!({"id": job, "wait_seconds": 60}));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    let tree = work_tree_asked(&asked);

    let pipe = factory.root.join(".wf").join("read-by-the-check");
    std::fs::write(&pipe, "").unwrap();
    hold_open(&pipe);
    std::fs::remove_file(tree.join("notes.txt")).unwrap();
    std::os::unix::fs::symlink(&pipe, tree.join("notes.txt")).unwrap();
    git(&tree, &["commit", "-q", "-am", "notes"]);
    mcp.next_id += 1;
    let submit = mcp.next_id;
    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": submit,
        "method": "tools/call",
        "params": {
            "name": "submit",
            "arguments": {"outcome": "done", "report": "wrote done", "wait_seconds": 120},
        },
    }));
    let mut check = open_once_read(&pipe, "the check says_done", A_JOB_OPENS_ITS_PIPE_WITHIN)
        .unwrap_or_else(|why| panic!("{why}"));

    let looked = mcp.answered("job", json!({"id": job, "wait_seconds": 0}));
    assert!(looked.contains("count_notes"), "{looked}");

    check.write_all(b"done\n").unwrap();
    drop(check);
    let mut line = String::new();
    mcp.stdout.read_line(&mut line).unwrap();
    let ended: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ended["id"], submit, "{ended}");
    assert!(line.contains("landed"), "{line}");
}

fn commits_three_times(checkout: &Path) {
    for name in ["one", "two", "three"] {
        std::fs::write(checkout.join(format!("{name}.txt")), name).unwrap();
        git(checkout, &["add", "-A"]);
        git(checkout, &["commit", "-q", "-m", &format!("Add {name}")]);
    }
}

fn state_of(checkout: &Path) -> [String; 4] {
    [
        git(checkout, &["rev-parse", "--symbolic-full-name", "HEAD"]),
        git(checkout, &["rev-parse", "HEAD"]),
        git(checkout, &["ls-files", "--stage"]),
        git(checkout, &["status", "--porcelain"]),
    ]
}

fn brings(id: i64) -> Value {
    json!({"unit": id, "bring_commits": true, "wait_seconds": 60})
}

#[test]
fn a_take_brings_the_commits_of_the_sessions_branch_names_them_and_leaves_the_checkout_as_it_was() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    commits_three_times(&checkout);
    let before = state_of(&checkout);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", brings(id));
    for title in ["Add one", "Add two", "Add three"] {
        assert!(asked.contains(title), "{asked}");
    }
    let tree = work_tree_asked(&asked);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), before[1]);
    assert_eq!(state_of(&checkout), before);
    let again = mcp.answered("take", brings(id));
    assert!(again.contains("Add one"), "{again}");
    assert_eq!(state_of(&checkout), before);
}

#[test]
fn a_take_that_would_leave_uncommitted_changes_behind_names_them_and_takes_nothing() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    commits_three_times(&checkout);
    let before = Checkout::dirtied(&checkout);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let (refused, text) = mcp.call("take", brings(id));
    assert!(refused, "{text}");
    for file in OWNERS_FILES {
        assert!(text.contains(&format!("- {file}")), "{text}");
    }
    assert_eq!(factory.unit(id)["state"], "queued");
    assert_eq!(factory.unit(id)["attempt"], 0);
    assert_eq!(Checkout::of(&checkout), before);
}

#[test]
fn a_take_refuses_to_bring_a_commit_that_only_the_local_default_branch_holds_and_names_it() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    std::fs::write(factory.root.join("theirs.txt"), "not pushed").unwrap();
    git(&factory.root, &["add", "theirs.txt"]);
    git(&factory.root, &["commit", "-q", "-m", "Somebody's own"]);
    git(&checkout, &["merge", "-q", "--ff-only", "main"]);
    commits_three_times(&checkout);
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let (refused, text) = mcp.call("take", brings(id));
    assert!(refused, "{text}");
    assert!(
        text.contains("Somebody's own") && !text.contains("Add one"),
        "{text}"
    );
    assert_eq!(factory.unit(id)["attempt"], 0);
    git(&factory.root, &["push", "-q", "origin", "main"]);
    let asked = mcp.answered("take", brings(id));
    assert!(
        asked.contains("Add one") && !asked.contains("Somebody's own"),
        "{asked}"
    );
}

#[test]
fn a_take_whose_commits_conflict_with_the_units_earlier_work_leaves_the_unit_as_it_was() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let mut mcp = mcp_in(&checkout, Some(SESSION));
    let asked = mcp.answered("take", json!({"unit": id, "wait_seconds": 60}));
    commit_notes(&work_tree_asked(&asked), "begun\n");
    mcp.answered(
        "submit",
        json!({"outcome": "hands_back", "report": "later", "wait_seconds": 60}),
    );
    commit_notes(&checkout, "otherwise\n");
    let unit = factory.unit(id);
    let refs = git(&factory.root, &["for-each-ref"]);
    let (refused, text) = mcp.call("take", brings(id));
    assert!(refused, "{text}");
    assert!(
        text.contains(&format!("the earlier work of unit {id}")) && text.contains("- notes.txt"),
        "{text}"
    );
    assert_eq!(factory.unit(id), unit);
    assert_eq!(git(&factory.root, &["for-each-ref"]), refs);

    git(&checkout, &["reset", "-q", "--hard", "HEAD~1"]);
    commits_three_times(&checkout);
    let tree = work_tree_asked(&mcp.answered("take", brings(id)));
    assert_eq!(
        std::fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "begun\n"
    );
    assert!(tree.join("three.txt").exists());
}

#[test]
fn leave_merging_to_the_factory_after_taking_a_unit() {
    let (factory, id) = Factory::with_notes_to_write();
    let checkout = factory.session_checkout("session");
    let vars = [
        ("CLAUDE_CODE_SESSION_ID", SESSION),
        ("TOOL_FACTORY_PULLS", "1"),
        ("TOOL_FACTORY_MERGES", "1"),
    ];
    let mut mcp = mcp_with(&checkout, &vars);
    mcp.answered("take", json!({"unit": id.to_string(), "wait_seconds": 60}));
    let (refused, why) = mcp.call("pr", json!({"verb":"merge","number":7}));
    assert!(
        refused && why.contains("leave the merge to wf"),
        "refuse the merge before contacting the host: {why}"
    );
    let ran = factory
        .command(&["pr", "merge", "7"])
        .current_dir(&checkout)
        .envs(vars)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains("leave the merge to wf"),
        "refuse the command too: {ran:?}"
    );
}
