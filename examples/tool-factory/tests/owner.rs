#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod newer_build;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::Duration;

use lane::Clock;
use newer_build::MovedStore;
use os::{JobName, Os};
use serde_json::{Value, json};
use test_services::{MadeOnce, command_in_world};
use uuid::Uuid;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const GROUND_RULES: &str = "Count with the factory's tools rather than by hand.";
const ENDS_WITHIN: Duration = Duration::from_secs(15);
const MORE_GROUND_RULES_ENV: &str = "TOOL_FACTORY_MORE_GROUND_RULES";

struct Checkout {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

struct Job {
    id: u64,
    state: String,
    name: String,
    tag: Option<String>,
}

fn makes_a_checkout_with_a_store(folder: &Path) {
    let root = folder.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let init = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    std::fs::write(root.join("notes.txt"), "one two\nthree\nfour five six\n").unwrap();
    let state_dir = root.join(".wf");
    std::fs::create_dir(&state_dir).unwrap();
    store::Store::open(&state_dir.join("state.db"), Uuid::now_v7()).unwrap();
}

fn world_of(checkout: &Path) -> &Path {
    checkout
        .ancestors()
        .find(|folder| folder.join("repo").is_dir())
        .unwrap()
}

fn factory_in(root: &Path) -> Command {
    let mut command = command_in_world(FACTORY, world_of(root));
    command
        .current_dir(root)
        .env_remove("WF_STATE_DIR")
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("TOOL_NO_DESCRIPTION");
    command
}

impl Checkout {
    fn new() -> Checkout {
        static MADE: MadeOnce = MadeOnce::new();
        let dir = tempfile::tempdir().unwrap();
        MADE.put_in(dir.path(), makes_a_checkout_with_a_store)
            .unwrap();
        let root = dir.path().join("repo");
        let checkout = Checkout { _dir: dir, root };
        checkout.has_a_store_id_no_other_has();
        checkout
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
        assert_eq!(changed, 1, "two checkouts of one id share their services");
    }

    fn database(&self) -> rusqlite::Result<rusqlite::Connection> {
        let mut database = rusqlite::Connection::open(self.state_dir().join("state.db"))?;
        database.busy_handler(Some(os::retry_while_busy))?;
        Ok(database)
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join(".wf")
    }

    fn factory(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = factory_in(&self.root);
        command.args(args);
        command
    }

    fn jobs(&self) -> Vec<Job> {
        self.jobs_on_record().unwrap()
    }

    fn jobs_on_record(&self) -> rusqlite::Result<Vec<Job>> {
        self.database()?
            .prepare("SELECT id, state, name, tag FROM job ORDER BY id")?
            .query_map([], |row| {
                Ok(Job {
                    id: row.get::<_, i64>(0)?.unsigned_abs(),
                    state: row.get(1)?,
                    name: row.get(2)?,
                    tag: row.get(3)?,
                })
            })?
            .collect()
    }

    fn job_state(&self, id: u64) -> String {
        self.jobs()
            .into_iter()
            .find(|job| job.id == id)
            .unwrap_or_else(|| panic!("no job {id}"))
            .state
    }

    fn mcp(&self) -> Mcp {
        mcp_in(&self.root)
    }
}

fn mcp_in(dir: &Path) -> Mcp {
    mcp_of_session(dir, None)
}

fn mcp_of_session(dir: &Path, session: Option<&str>) -> Mcp {
    mcp_started_as(Path::new(FACTORY), dir, session)
}

fn mcp_started_as(name: &Path, dir: &Path, session: Option<&str>) -> Mcp {
    let mut command = command_in_world(FACTORY, world_of(dir));
    command.arg0(name).arg("mcp");
    mcp_from(command, dir, session)
}

fn mcp_from(mut command: Command, dir: &Path, session: Option<&str>) -> Mcp {
    command
        .current_dir(dir)
        .env_remove("WF_STATE_DIR")
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID");
    if let Some(session) = session {
        command.env("CLAUDE_CODE_SESSION_ID", session);
    }
    initialized(command, dir)
}

fn initialized(mut command: Command, dir: &Path) -> Mcp {
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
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
    assert_eq!(initialized["result"]["serverInfo"]["name"], "tool-factory");
    assert_eq!(
        initialized["result"]["capabilities"]["tools"]["listChanged"],
        true
    );
    mcp.instructions = initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .to_owned();
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    mcp
}

impl Checkout {
    fn services_left(&self, service_manager: &impl Os) -> Vec<JobName> {
        let jobs = self.jobs_on_record().unwrap_or_default();
        let of_this_store = jobs
            .first()
            .and_then(|job| Some(job.name.rsplit_once('-')?.0));
        of_this_store.map_or_else(Vec::new, |store| {
            service_manager
                .names(&format!("{store}-"))
                .unwrap_or_default()
        })
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let service_manager = os::Systemd::new().admitting_apart_in(&self.root);
        for service in self.services_left(&service_manager) {
            let _ = service_manager.forget(&service, Some(ENDS_WITHIN));
        }
    }
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
    instructions: String,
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
        let reply = self.hears();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn hears(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn send_at_once(&mut self, calls: &[(&str, Value)]) -> Vec<i64> {
        let mut lines = String::new();
        let mut ids = Vec::new();
        for (tool, arguments) in calls {
            self.next_id += 1;
            ids.push(self.next_id);
            let call = json!({"jsonrpc": "2.0", "id": self.next_id, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
            lines.push_str(&format!("{call}\n"));
        }
        self.stdin
            .as_mut()
            .unwrap()
            .write_all(lines.as_bytes())
            .unwrap();
        ids
    }

    fn hears_the_tools_changed(&mut self) {
        assert_eq!(
            self.hears(),
            json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
        );
    }

    fn call(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        let reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &reply["result"];
        (
            result["isError"]
                .as_bool()
                .unwrap_or_else(|| panic!("{reply}")),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn started_job(&mut self, name: &str) -> u64 {
        let (refused, text) = self.call("start_job", json!({"name": name}));
        assert!(!refused, "{text}");
        let id = text
            .split("as job ")
            .nth(1)
            .and_then(|rest| rest.split('.').next())
            .unwrap_or_else(|| panic!("{text}"));
        id.parse().unwrap()
    }

    fn end_session(mut self) {
        drop(self.stdin.take());
        for _ in 0..300 {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the server did not exit after its stdin closed");
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn names(mcp: &mut Mcp) -> Vec<String> {
    mcp.request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn after_naming(tree: &Path, text: &str) -> String {
    text.strip_prefix(&format!("About the work tree {}.\n", tree.display()))
        .unwrap_or_else(|| panic!("{text}"))
        .to_owned()
}

fn after_asking_to_give_again(tree: &Path, checkout: &Path, text: &str) -> String {
    text.strip_prefix(&format!(
        "About the work tree {}. Give this directory again in each call of run_check that this answer asks for: a call with no directory is about {}.\n",
        tree.display(),
        checkout.display()
    ))
    .unwrap_or_else(|| panic!("{text}"))
    .to_owned()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{what} did not happen within 30s");
}

#[test]
fn a_tool_with_a_blank_description_is_refused_by_name_when_mcp_starts() {
    refuses_a_tool_with_a_blank_description(&["mcp"]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_tool_with_a_blank_description_is_refused_by_name_when_a_lane_starts() {
    refuses_a_tool_with_a_blank_description(&["lane", "--name", "a", "--until-empty"]);
}

fn refuses_a_tool_with_a_blank_description(args: &[&str]) {
    let refused = Checkout::new()
        .command(args)
        .env("TOOL_NO_DESCRIPTION", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("\"undescribed\" has no description"),
        "{stderr}"
    );
}

#[test]
fn an_owners_session_is_told_what_to_use_then_the_factorys_tools_and_ground_rules_then_wfs_advice()
{
    let checkout = Checkout::new();
    let mcp = checkout.mcp();
    let state_dir = checkout.state_dir();
    let lines: Vec<&str> = mcp.instructions.lines().collect();
    assert_eq!(
        lines,
        [
            &format!(
                "This is the repo of the wfactory factory tool-factory, in a session someone opened. The harness runs checks in {}.",
                checkout.root.canonicalize().unwrap().display()
            ),
            "Start a heavy command with start_job rather than in Bash, so the machine's memory and slots hold for everyone.",
            "To judge a change made outside any unit, call run_check, which runs a check on this checkout as it stands.",
            "This session cannot take one of the factory's units: neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set where its server runs. Only in Codex, whose calls name their thread, can it take one all the same: call take with the unit's id or key.",
            &format!(
                "Lanes may be working right now, each in a work tree of its own: leave those, the state directory {} and the git refs under refs/wf/ alone.",
                state_dir.display()
            ),
            "Read GitHub with `github_read`: issues and pull requests, lists of both, a pull request's changes and failed checks, and job logs. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.",
            "The jobs: count_notes, count_slowly, count_too_long.",
            "The checks: has_notes. Call needed_checks to see which the change calls for, and verified for what did and did not pass on these files before you say the work is checked.",
            "",
            "The factory's own tools:",
            "count_lines: Count the lines of one file in this unit's work tree, and name the unit",
            "count_words: Count the words of one file in this checkout",
            "show_file: Return the whole text of one file in this checkout",
            "",
            GROUND_RULES,
            "",
            &format!(
                "wf already has these, so write none of your own anywhere in the repo: a cache of slow results (`wf::Cache`), hooks and guards that speak while an agent works (`Factory::on_hook`, `Factory::guard`), and jobs, which lock, limit memory and wait. `{FACTORY} harness-anything --help` gives the call for each. Where one does not fit, tell the person and extend wf here with `Factory::extends_wf`. Tell the agents you start."
            ),
            &format!(
                "The factory's own commands: run `{FACTORY} --help`. One of them, `scratch new NAME`, makes a folder for scripts, downloads and notes."
            ),
            &format!(
                "Jobs fill memory, not cores: if cores idle and nothing waits in `{FACTORY} job room`, start wider or more jobs, and if a job waits with memory to spare, fix that fault. `{FACTORY} job start --wait 8h` waits for room itself: never write a loop around start."
            ),
        ]
    );
}

#[test]
fn a_factory_with_programs_off_github_loses_the_line_about_github_read_and_no_other() {
    let checkout = Checkout::new();
    let before = checkout.mcp().instructions.clone();
    let added = Command::new("git")
        .args([
            "remote",
            "add",
            "origin",
            "https://forge.example.test/o/r.git",
        ])
        .current_dir(&checkout.root)
        .status()
        .unwrap();
    assert!(added.success());
    let mut mcp = checkout.mcp();
    let expected: Vec<&str> = before
        .lines()
        .filter(|line| !line.contains("github_read"))
        .collect();
    assert_eq!(mcp.instructions.lines().collect::<Vec<_>>(), expected);
    assert_eq!(before.lines().count(), expected.len() + 1);
    assert!(!names(&mut mcp).contains(&String::from("github_read")));
}

#[test]
fn a_tool_server_that_starts_tidies_scratch_and_leaves_a_folder_in_use() {
    let checkout = Checkout::new();
    let made = checkout.factory(&["scratch", "new", "data"]);
    assert!(made.status.success(), "{made:?}");
    let in_use = String::from_utf8(made.stdout).unwrap();
    let left = checkout.state_dir().join("scratch/leaving/a");
    std::fs::create_dir_all(left.join("data")).unwrap();
    let mcp = checkout.mcp();
    let is_gone = (0..1500).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !left.exists()
    });
    assert!(is_gone, "{left:?} stays");
    mcp.end_session();
    assert!(Path::new(in_use.trim_end()).is_dir());
}

#[test]
fn ground_rules_too_long_for_an_app_fail_the_install_and_are_still_served_whole_with_a_warning() {
    let checkout = Checkout::new();
    let rules = "é".repeat(3000);
    let manifest = checkout.root.join("examples/tool-factory/Cargo.toml");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "").unwrap();
    let refused = checkout
        .command(&["mcp", "--install"])
        .env(MORE_GROUND_RULES_ENV, &rules)
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        why.contains(" characters over the 4096") && why.contains(".ground_rules("),
        "{why}"
    );
    assert!(!checkout.root.join(".mcp.json").exists());

    let mut command = command_in_world(FACTORY, world_of(&checkout.root));
    command.arg("mcp").env(MORE_GROUND_RULES_ENV, &rules);
    let mcp = mcp_from(command, &checkout.root, None);
    assert!(mcp.instructions.contains(GROUND_RULES));
    assert!(mcp.instructions.contains(&rules));
    assert!(!mcp.instructions.contains("cache --help"));
    mcp.end_session();
    let logged = checkout.factory(&["--json", "log", "--name", "mcp.instructions_too_long"]);
    assert!(logged.status.success(), "{logged:?}");
    let warned: Vec<Value> = serde_json::from_slice(&logged.stdout).unwrap();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0]["level"], "WARN", "{warned:?}");
    assert!(warned[0]["fields"]["over"].as_u64().unwrap() > 0);
}

#[test]
fn an_owners_session_is_told_when_the_code_is_newer_than_its_server() {
    let checkout = Checkout::new();
    let manifest = checkout.root.join("Cargo.toml");
    std::fs::write(&manifest, "[workspace]\n").unwrap();
    let added = Command::new("git")
        .args(["add", "Cargo.toml"])
        .current_dir(&checkout.root)
        .status()
        .unwrap();
    assert!(added.success());
    let built = Path::new(FACTORY).metadata().unwrap().modified().unwrap();
    let written = |at| {
        std::fs::File::open(&manifest)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    let after_what_to_use = |mcp: &Mcp| mcp.instructions.lines().nth(3).unwrap().to_owned();
    written(built);
    assert!(after_what_to_use(&checkout.mcp()).starts_with("This session cannot take"));
    written(built + Duration::from_secs(60));
    assert_eq!(
        after_what_to_use(&checkout.mcp()),
        "The code was written after this server was built, so its tools and commands may lack what changed. A session started after `cargo build --release --manifest-path examples/tool-factory/Cargo.toml --bin tool-factory` gets this checkout's, if that build can open the state."
    );
}

#[test]
fn a_session_served_by_a_runs_copy_is_told_to_run_commands_with_cargo() {
    let checkout = Checkout::new();
    let copy = checkout.state_dir().join("run/0a/tool-factory");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, "").unwrap();
    let mcp = mcp_started_as(&copy, &checkout.root, None);
    assert!(
        mcp.instructions.contains(
            "The factory's own commands: run `cargo run -q --release --manifest-path examples/tool-factory/Cargo.toml --bin tool-factory -- --help`."
        ),
        "{}",
        mcp.instructions
    );
}

#[test]
fn an_owners_session_is_served_take_and_every_tool_and_those_on_a_unit_wait_for_one() {
    let checkout = Checkout::new();
    let mut mcp = checkout.mcp();
    let offered = [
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
        "github_read",
    ];
    assert_eq!(names(&mut mcp), offered);
    let (refused, text) = mcp.call("count_words", json!({"path": "notes.txt"}));
    assert!(!refused, "{text}");
    assert_eq!(
        text,
        format!("notes.txt has 6 words, in {}", checkout.root.display())
    );
    let (refused, text) = mcp.call("past_answers", json!({"words": "colour"}));
    assert!(!refused, "{text}");
    assert_eq!(text, r#"no settled question matches "colour""#);
    for needs_a_unit in ["count_lines", "run_check", "read_inputs"] {
        let arguments = match needs_a_unit {
            "run_check" => json!({"check": "says_done"}),
            "read_inputs" => json!({}),
            _ => json!({"path": "notes.txt"}),
        };
        let (refused, text) = mcp.call(needs_a_unit, arguments);
        assert!(refused, "{needs_a_unit}: {text}");
        let refusal = "is for a session that holds a unit: call take with a unit's id or key first";
        let expected = match needs_a_unit {
            "run_check" => format!(
                "with no unit, run_check's check is one of: has_notes. The check \"says_done\" {refusal}"
            ),
            _ => format!("{needs_a_unit} {refusal}"),
        };
        assert_eq!(text, expected);
    }
    let reply = mcp.request(
        "tools/call",
        json!({"name": "ask_owner", "arguments": {"question": "?"}}),
    );
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("this session's tools are {}", json!(offered))),
        "{reply}"
    );
}

#[test]
fn a_session_with_no_unit_gets_a_verdict_on_its_checkout_and_a_pass_stands_until_a_file_changes() {
    let checkout = Checkout::new();
    std::fs::write(checkout.root.join(".gitignore"), ".wf\n").unwrap();
    let mut mcp = checkout.mcp();
    let mut has_notes = || {
        let (refused, text) = mcp.call("run_check", json!({"check": "has_notes"}));
        assert!(!refused, "{text}");
        after_naming(&checkout.root, &text)
    };
    let ids = || -> Vec<u64> { checkout.jobs().iter().map(|job| job.id).collect() };
    let first = has_notes();
    assert!(first.starts_with("the check has_notes passed."), "{first}");
    assert!(first.trim_end().ends_with("four five six"), "{first}");
    let job = ids()[0];
    assert!(
        first.contains(&format!("Full output for job {job} is in ")),
        "{first}"
    );
    let again = has_notes();
    assert!(
        again.contains("it already passed on exactly these files, in a session with no unit at ")
            && again.contains(&format!(", as job {job}. Its full output is in ")),
        "{again}"
    );
    assert_eq!(ids(), [job]);
    std::fs::write(checkout.root.join("untracked.txt"), "new\n").unwrap();
    assert!(has_notes().starts_with("the check has_notes passed."));
    std::fs::write(checkout.root.join("notes.txt"), "nothing\n").unwrap();
    let failed = has_notes();
    assert!(
        failed.starts_with("the check has_notes failed: exit 1."),
        "{failed}"
    );
    let ran = ids();
    assert_eq!(ran.len(), 3);
    assert!(
        failed.contains(&format!("Full output for job {} is in ", ran[2])),
        "{failed}"
    );
}

#[test]
fn a_check_asked_for_two_folders_down_runs_at_the_checkouts_top() {
    let checkout = Checkout::new();
    installs_its_mcp_files(&checkout);
    let release = checkout.root.join("target/release/tool-factory");
    std::fs::create_dir_all(release.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(FACTORY, &release).unwrap();
    let below = checkout.root.join("packages/one");
    std::fs::create_dir_all(&below).unwrap();
    std::fs::write(below.join("notes.txt"), "nothing\n").unwrap();
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(checkout.root.join(".mcp.json")).unwrap())
            .unwrap();
    let entry = &file["mcpServers"]["wf"];
    let mut command =
        command_in_world(entry["command"].as_str().unwrap(), world_of(&checkout.root));
    command.args(
        entry["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap()),
    );
    let mut mcp = mcp_from(command, &below, None);
    let (refused, text) = mcp.call("run_check", json!({"check": "has_notes"}));
    assert!(!refused, "{text}");
    let text = after_naming(&checkout.root, &text);
    assert!(text.starts_with("the check has_notes passed."), "{text}");
    assert!(text.trim_end().ends_with("four five six"), "{text}");
}

const CODEX_ALWAYS_PASSES: [&str; 6] = ["HOME", "PATH", "SHELL", "USER", "LANG", "LOGNAME"];

fn codex_entry(checkout: &Checkout) -> Value {
    std::fs::create_dir_all(checkout.root.join(".codex")).unwrap();
    installs_its_mcp_files(checkout);
    is_built_in(checkout);
    let config = std::fs::read_to_string(checkout.root.join(".codex/config.toml")).unwrap();
    toml::from_str::<Value>(&config).unwrap()["mcp_servers"]["wf"].clone()
}

fn words(list: &Value) -> Vec<&str> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter().map(|word| word.as_str().unwrap()).collect()
}

fn started_by_codex(entry: &Value, checkout: &Checkout) -> Mcp {
    let mut command =
        command_in_world(entry["command"].as_str().unwrap(), world_of(&checkout.root));
    let of_the_tests_world: Vec<_> = command
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
        .collect();
    let passed = words(&entry["env_vars"]);
    let of_a_lane = ["WF_STATE_DIR", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"];
    let of_the_person = std::env::vars_os()
        .filter(|(name, _)| !of_a_lane.iter().any(|lane| name == *lane))
        .chain([("T3CODE_THREAD_ID".into(), "a-thread".into())])
        .filter(|(name, _)| {
            CODEX_ALWAYS_PASSES
                .iter()
                .chain(&passed)
                .any(|passed| name == *passed)
        });
    command
        .args(words(&entry["args"]))
        .env_clear()
        .envs(of_the_person)
        .envs(of_the_tests_world);
    initialized(command, &checkout.root)
}

#[test]
fn codex_passes_the_persons_settings_to_the_installed_server() {
    let checkout = Checkout::new();
    let entry = codex_entry(&checkout);
    let passed = words(&entry["env_vars"]);
    for name in ["XDG_CONFIG_HOME", "WF_PERSONAL_SHOW_TITLE"] {
        assert_eq!(
            passed.iter().filter(|&&variable| variable == name).count(),
            1,
            "mcp --install must name {name} once in the Codex server's env_vars: {passed:?}"
        );
    }
}

#[test]
fn a_session_opened_in_codex_starts_a_job_and_finds_it_again_through_the_variables_its_entry_names()
{
    let checkout = Checkout::new();
    let entry = codex_entry(&checkout);
    let mut mcp = started_by_codex(&entry, &checkout);
    let id = mcp.started_job("count_notes");
    let (refused, text) = mcp.call("job", json!({"id": id, "wait_seconds": 20}));
    assert!(!refused, "{text}");
    assert!(
        text.starts_with(&format!("the job count_notes (job {id}) succeeded")),
        "{text}"
    );
    mcp.end_session();
    let logged = checkout.factory(&["--json", "log", "--name", "mcp.owner_session_started"]);
    let logged: Vec<Value> = serde_json::from_slice(&logged.stdout).unwrap();
    assert_eq!(logged[0]["fields"]["holder"], "t3-thread-a-thread");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds the systemd user manager through a variable"
)]
fn a_session_opened_in_codex_starts_no_job_without_the_variables_its_entry_names() {
    let checkout = Checkout::new();
    let mut without = codex_entry(&checkout);
    without.as_object_mut().unwrap().remove("env_vars");
    let mut mcp = started_by_codex(&without, &checkout);
    let (_, text) = mcp.call("start_job", json!({"name": "count_notes"}));
    assert!(
        text.starts_with("the job count_notes did not start"),
        "{text}"
    );
}

#[test]
fn codex_waits_for_a_tool_longer_than_the_longest_wait_any_tool_accepts() {
    let checkout = Checkout::new();
    let limit = codex_entry(&checkout)["tool_timeout_sec"].as_u64().unwrap();
    assert_longer_than_every_wait(&checkout, "Codex", limit);
}

fn assert_longer_than_every_wait(checkout: &Checkout, app: &str, limit: u64) {
    let offered = checkout.mcp().request("tools/list", json!({}));
    let waits: Vec<(&str, u64)> = offered["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| {
            let wait = &tool["inputSchema"]["properties"]["wait_seconds"]["maximum"];
            Some((tool["name"].as_str().unwrap(), wait.as_u64()?))
        })
        .collect();
    assert!(
        waits.iter().any(|(tool, _)| *tool == "run_check"),
        "{waits:?}"
    );
    for (tool, wait) in waits {
        assert!(
            limit > wait,
            "{tool} may wait {wait} seconds, {app} {limit}"
        );
    }
}

fn is_built_in(checkout: &Checkout) {
    let release = checkout.root.join("target/release/tool-factory");
    std::fs::create_dir_all(release.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(FACTORY, &release).unwrap();
}

#[test]
fn cursor_opencode_and_gemini_cli_each_start_the_server_from_the_entry_in_their_own_file() {
    let checkout = Checkout::new();
    installs_its_mcp_files(&checkout);
    is_built_in(&checkout);
    let every_app = ["--app", "cursor", "--app", "opencode", "--app", "gemini"];
    let installed = checkout.factory(&[&["mcp", "--install"], every_app.as_slice()].concat());
    assert!(installed.status.success(), "{installed:?}");
    let settings = |file: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(checkout.root.join(file)).unwrap()).unwrap()
    };
    let below = checkout.root.join("packages/one");
    std::fs::create_dir_all(&below).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();

    let cursor = &settings(".cursor/mcp.json")["mcpServers"]["wf"];
    let top = checkout.root.to_str().unwrap();
    let mut command = command_in_world(
        cursor["command"].as_str().unwrap(),
        world_of(&checkout.root),
    );
    command.args(
        words(&cursor["args"])
            .iter()
            .map(|word| word.replace("${workspaceFolder}", top)),
    );
    mcp_from(command, elsewhere.path(), None).end_session();

    let opencode = &settings("opencode.json")["mcp"]["wf"];
    let start = words(&opencode["command"]);
    let mut command = command_in_world(start[0], world_of(&checkout.root));
    command.args(&start[1..]);
    mcp_from(command, &below, None).end_session();
    let limit = opencode["timeout"].as_u64().unwrap() / 1000;
    assert_longer_than_every_wait(&checkout, "OpenCode", limit);

    let gemini = &settings(".gemini/settings.json")["mcpServers"]["wf"];
    let mut command = command_in_world(
        gemini["command"].as_str().unwrap(),
        world_of(&checkout.root),
    );
    command.args(words(&gemini["args"]));
    for (name, value) in gemini["env"].as_object().unwrap() {
        assert_eq!(value, &json!(format!("${name}")));
        command.env(name, std::env::var(name).unwrap_or_default());
    }
    mcp_from(command, &checkout.root, None).end_session();
    let limit = gemini["timeout"].as_u64().unwrap() / 1000;
    assert_longer_than_every_wait(&checkout, "Gemini CLI", limit);
}

#[test]
fn an_owners_session_logs_the_tools_it_was_offered_under_its_own_id() {
    let checkout = Checkout::new();
    let mut mcp = checkout.mcp();
    let reply = mcp.request("tools/list", json!({}));
    let tools = &reply["result"]["tools"];
    let names: Vec<&Value> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| &tool["name"])
        .collect();
    let instruction_bytes = mcp.instructions.len();
    let factory_tools_bytes = mcp
        .instructions
        .split("\n\n")
        .find(|part| part.starts_with("The factory's own tools:"))
        .unwrap()
        .len();
    mcp.end_session();
    let logged = |name: &str| {
        let logged = checkout.factory(&["--json", "log", "--name", name]);
        assert!(logged.status.success(), "{logged:?}");
        serde_json::from_slice::<Vec<Value>>(&logged.stdout).unwrap()
    };
    let started = logged("mcp.owner_session_started");
    assert_eq!(started.len(), 1, "{started:?}");
    let offered = logged("tools.offered");
    assert_eq!(offered.len(), 1, "{offered:?}");
    assert_eq!(
        offered[0]["fields"],
        json!({
            "owner_session": started[0]["fields"]["owner_session"],
            "kind": "session",
            "tools": json!(names).to_string(),
            "checks": json!(["has_notes"]).to_string(),
            "jobs": json!(["count_notes", "count_slowly", "count_too_long"]).to_string(),
            "tool_bytes": tools.to_string().len(),
            "instruction_bytes": instruction_bytes,
            "factory_tools_bytes": factory_tools_bytes,
            "build": os::Build::of_file(Path::new(FACTORY)).unwrap().hex(),
        })
    );
}

#[test]
fn an_owners_session_starts_a_job_in_its_checkout_and_the_job_outlives_a_crashing_tool_and_ends_with_the_session()
 {
    let checkout = Checkout::new();
    let mut command = checkout.command(&["mcp"]);
    command.env("TOOL_FACTORY_CRASHING_TOOL", "1");
    let mut mcp = initialized(command, &checkout.root);
    let counted = mcp.started_job("count_notes");
    let (refused, text) = mcp.call("job", json!({"id": counted, "wait_seconds": 20}));
    assert!(!refused, "{text}");
    assert!(
        text.starts_with(&format!(
            "the job count_notes (job {counted}) succeeded (exit 0)"
        )),
        "{text}"
    );
    assert!(text.trim_end().ends_with('3'), "{text}");
    let slow = mcp.started_job("count_slowly");
    let (refused, text) = mcp.call("letter_at", json!({"index": 3}));
    assert!(
        refused && text.contains("the len is 3 but the index is 3"),
        "{text}"
    );
    let (refused, text) = mcp.call("start_job", json!({"name": "count_slowly"}));
    assert!(!refused, "{text}");
    assert!(
        text.starts_with(&format!(
            "not started again: the job count_slowly is still running as job {slow}"
        )),
        "{text}"
    );
    let (refused, text) = mcp.call("job", json!({"id": slow, "wait_seconds": 0}));
    assert!(!refused, "{text}");
    assert!(text.contains("or when this session ends"), "{text}");
    let (refused, text) = mcp.call("job", json!({"id": 999, "wait_seconds": 0}));
    assert!(refused, "{text}");
    assert!(
        text.starts_with("job 999 was not started by this session"),
        "{text}"
    );
    let tags: Vec<String> = checkout
        .jobs()
        .into_iter()
        .map(|job| job.tag.unwrap())
        .collect();
    assert!(
        tags.iter()
            .all(|tag| tag.starts_with('o') && tag.ends_with(".r1.l60000")),
        "{tags:?}"
    );
    mcp.end_session();
    wait_for("the slow job stopping", || {
        checkout.job_state(slow) == "stopping"
    });
    assert_eq!(checkout.job_state(counted), "exited");
}

#[test]
fn an_owners_server_cuts_the_output_of_a_job_that_ended_long_ago_as_it_starts() {
    const FIFTEEN_DAYS_MS: i64 = 15 * 24 * 60 * 60 * 1000;
    let checkout = Checkout::new();
    let mut first = checkout.mcp();
    let [old, recent] = [(); 2].map(|()| {
        let id = first.started_job("count_notes");
        let (refused, text) = first.call("job", json!({"id": id, "wait_seconds": 20}));
        assert!(!refused && text.contains("exit 0"), "{text}");
        id
    });
    first.end_session();
    let output = |id: u64| checkout.state_dir().join("jobs").join(format!("{id}.out"));
    let whole = format!("{}the last line\n", "counting\n".repeat(10_000));
    for id in [old, recent] {
        std::fs::write(output(id), &whole).unwrap();
    }
    rusqlite::Connection::open(checkout.state_dir().join("state.db"))
        .unwrap()
        .execute(
            &format!("UPDATE job SET ended_at = ended_at - {FIFTEEN_DAYS_MS} WHERE id = {old}"),
            [],
        )
        .unwrap();
    let mut second = checkout.mcp();
    names(&mut second);
    let cut = std::fs::read_to_string(output(old)).unwrap();
    assert!(cut.len() < 5_000, "{}", cut.len());
    assert!(cut.ends_with("the last line\n"), "{cut}");
    assert_eq!(std::fs::read_to_string(output(recent)).unwrap(), whole);
}

#[test]
fn a_job_a_killed_owners_server_left_running_is_stopped_at_its_limit_without_it() {
    let checkout = Checkout::new();
    let mut first = checkout.mcp();
    let left = first.started_job("count_too_long");
    let within = first.started_job("count_slowly");
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert_ne!(checkout.job_state(left), "stopping");
    let _second = checkout.mcp();
    wait_for(
        "the job left running stopped, by systemd or the next server",
        || matches!(checkout.job_state(left).as_str(), "stopping" | "stopped"),
    );
    let state = checkout.job_state(within);
    assert_ne!(state, "stopping");
    assert_ne!(state, "stopped");
}

#[test]
fn a_state_dir_given_to_an_owners_session_is_the_one_it_names() {
    let checkout = Checkout::new();
    let elsewhere = checkout.root.join("elsewhere");
    let mut child = command_in_world(FACTORY, world_of(&checkout.root))
        .arg("mcp")
        .current_dir(&checkout.root)
        .env("WF_STATE_DIR", &elsewhere)
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    writeln!(stdin, "{initialize}").unwrap();
    let mut said = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    drop(stdin);
    child.wait().unwrap();
    let reply: Value = serde_json::from_str(&said).unwrap();
    let instructions = reply["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains(&format!("the state directory {} and", elsewhere.display())),
        "{instructions}"
    );
    assert!(Path::new(&elsewhere).join("state.db").exists());
}

fn installs_its_mcp_files(checkout: &Checkout) {
    let manifest = checkout.root.join("examples/tool-factory/Cargo.toml");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "").unwrap();
    let installed = checkout.factory(&["mcp", "--install"]);
    assert!(installed.status.success(), "{installed:?}");
}

fn opened_before_the_build(checkout: &Checkout) -> Mcp {
    installs_its_mcp_files(checkout);
    let bin = checkout.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    os::write_program(
        bin.join("cargo"),
        format!(
            "#!/bin/sh\n[ \"$1\" = build ] || exit 0\nfor tenth in $(seq 300); do [ -e may-end ] && break; sleep 0.1; done\nmkdir -p target/release && ln -s '{FACTORY}' target/release/tool-factory\n"
        ),
    )
    .unwrap();
    let mut command = command_in_world("sh", world_of(&checkout.root));
    command.arg("examples/tool-factory/mcp.sh").env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
    let mut mcp = mcp_from(command, &checkout.root, None);
    assert!(
        mcp.instructions.contains("is being built"),
        "{}",
        mcp.instructions
    );
    assert!(names(&mut mcp).is_empty());

    std::fs::write(checkout.root.join("may-end"), "").unwrap();
    let mut changed = String::new();
    mcp.stdout.read_line(&mut changed).unwrap();
    assert!(
        changed.contains("notifications/tools/list_changed"),
        "{changed}"
    );
    let offered = names(&mut mcp);
    assert!(offered.contains(&String::from("start_job")), "{offered:?}");
    mcp
}

fn assert_carries_the_unheard_instructions(first: &Value) {
    assert_eq!(first["isError"], false, "{first}");
    let told = first["content"][1]["text"].as_str().unwrap();
    assert!(
        told.contains("began before its harness was built") && told.contains(GROUND_RULES),
        "{told}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_session_opened_before_the_build_gets_the_real_tools_on_its_connection_and_its_instructions_once()
 {
    let checkout = Checkout::new();
    let mut mcp = opened_before_the_build(&checkout);
    let asked = json!({"name": "past_answers", "arguments": {"words": "notes"}});
    let first = mcp.request("tools/call", asked.clone());
    assert_carries_the_unheard_instructions(&first["result"]);
    let second = mcp.request("tools/call", asked)["result"].clone();
    assert_eq!(second["content"].as_array().unwrap().len(), 1, "{second}");
    mcp.end_session();
    assert_eq!(
        std::fs::read_dir(checkout.root.join(".git/wf-build"))
            .unwrap()
            .filter(|file| {
                let name = file.as_ref().unwrap().file_name();
                !["lock", "log", "outcome"].contains(&name.to_str().unwrap())
            })
            .count(),
        0,
        "the request the launcher held is gone once the server has it"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_newer_build_that_takes_over_before_the_first_answer_tells_the_instructions_not_heard_yet() {
    let checkout = Checkout::new();
    let mut mcp = opened_before_the_build(&checkout);
    let store = MovedStore::of(&checkout.state_dir());
    store.has_a_newer_build();
    store.moves();
    let ids = mcp.send_at_once(&[
        ("past_answers", json!({"words": "notes"})),
        ("past_answers", json!({"words": "notes"})),
    ]);
    mcp.hears_the_tools_changed();
    let [first, second] = [mcp.hears(), mcp.hears()];
    assert_eq!(json!([first["id"], second["id"]]), json!(ids));
    assert_carries_the_unheard_instructions(&first["result"]);
    let content = second["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "{second}");
}

#[test]
fn an_owners_session_whose_store_moved_refuses_the_call_names_the_jobs_it_leaves_running_and_ends_with_75()
 {
    let checkout = Checkout::new();
    let mut mcp = checkout.mcp();
    let slow = mcp.started_job("count_slowly");
    let state = rusqlite::Connection::open(checkout.state_dir().join("state.db")).unwrap();
    let version: i64 = state
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    state
        .pragma_update(None, "user_version", version + 1)
        .unwrap();
    let (refused, text) = mcp.call("job", json!({"id": slow, "wait_seconds": 0}));
    assert!(refused, "{text}");
    assert!(
        text.starts_with("Nothing was done: this factory moved to a newer wf build"),
        "{text}"
    );
    assert!(
        text.ends_with(&format!(
            "The jobs this session started keep running: count_slowly (job {slow}). The server answering next cannot reach them, since this one does not hold the session's lock (another server for the same session does, or the session has no id), so it cannot report on or stop them, and each ends at its time limit."
        )),
        "{text}"
    );
    let status = mcp.child.wait().unwrap();
    assert_eq!(status.code(), Some(75), "{status:?}");
    state.pragma_update(None, "user_version", version).unwrap();
    let left = checkout.job_state(slow);
    assert!(
        left == "running" || left == "launching",
        "a server ended for a moved store does not stop its jobs, as a kill does not: {left}"
    );
}

fn text_of(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"))
}

#[test]
fn calls_sent_at_once_after_the_store_moved_are_each_answered_once_by_the_newer_build_on_the_same_pipes()
 {
    for session in [None, Some("a-session")] {
        let checkout = Checkout::new();
        let mut mcp = mcp_of_session(&checkout.root, session);
        let offered = names(&mut mcp);
        let slow = mcp.started_job("count_slowly");
        let store = MovedStore::of(&checkout.state_dir());
        store.has_a_newer_build();
        for _ in 0..2 {
            store.moves();
            let ids = mcp.send_at_once(&[
                ("job", json!({"id": slow, "wait_seconds": 0})),
                ("count_words", json!({"path": "notes.txt"})),
                ("past_answers", json!({"words": "colour"})),
            ]);
            mcp.hears_the_tools_changed();
            let replies = [mcp.hears(), mcp.hears(), mcp.hears()];
            let answered: Vec<&Value> = replies.iter().map(|reply| &reply["id"]).collect();
            assert_eq!(json!(answered), json!(ids), "{session:?}");
            assert!(
                text_of(&replies[0]).starts_with(&format!(
                    "the job count_slowly (job {slow}) is still running"
                )),
                "{session:?}: {}",
                replies[0]
            );
            assert!(
                text_of(&replies[1]).starts_with("notes.txt has 6 words"),
                "{}",
                replies[1]
            );
            assert!(
                text_of(&replies[2]).starts_with("no settled question"),
                "{}",
                replies[2]
            );
        }
        assert_eq!(names(&mut mcp), offered, "{session:?}");
        mcp.end_session();
        assert_ne!(
            checkout.job_state(slow),
            "running",
            "the job started before both moves ends with the session: {session:?}"
        );
        let handed_over = std::fs::read_dir(checkout.state_dir())
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().contains("handed-over")
            })
            .count();
        assert_eq!(handed_over, 0, "what was handed over is removed once read");
    }
}

#[test]
fn a_call_the_store_moves_under_says_so_and_the_newer_build_answers_it_when_made_again() {
    let checkout = Checkout::new();
    let mut mcp = checkout.mcp();
    let slow = mcp.started_job("count_slowly");
    let store = MovedStore::of(&checkout.state_dir());
    store.has_a_newer_build();
    let waits = mcp.send_at_once(&[("job", json!({"id": slow, "wait_seconds": 25}))]);
    std::thread::sleep(Duration::from_secs(1));
    store.moves();
    let reply = mcp.hears();
    assert_eq!(reply["id"], waits[0], "{reply}");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        text_of(&reply).starts_with("This factory moved to a newer wf build while this call ran ("),
        "{reply}"
    );
    let again = mcp.send_at_once(&[("job", json!({"id": slow, "wait_seconds": 0}))]);
    mcp.hears_the_tools_changed();
    let reply = mcp.hears();
    assert_eq!(reply["id"], again[0], "{reply}");
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

#[test]
fn a_moved_store_no_build_takes_over_gets_the_refusal_once_and_exit_75() {
    let starts_only_when_tried =
        format!("case \"$*\" in *--start-only*) exit 0;; esac\nexec '{FACTORY}' \"$@\"");
    let builds = [
        ("no build", None),
        ("a build that cannot open the store", Some("exit 1")),
        (
            "a build that fails to start",
            Some(starts_only_when_tried.as_str()),
        ),
    ];
    for (which, built) in builds {
        let checkout = Checkout::new();
        let mut mcp = checkout.mcp();
        let store = MovedStore::of(&checkout.state_dir());
        if let Some(does) = built {
            store.has_a_build_that(does);
        }
        store.moves();
        let ids = mcp.send_at_once(&[("count_words", json!({"path": "notes.txt"}))]);
        let reply = mcp.hears();
        assert_eq!(reply["id"], ids[0], "{which}: {reply}");
        assert_eq!(reply["result"]["isError"], true, "{which}: {reply}");
        assert!(
            text_of(&reply).starts_with("Nothing was done: this factory moved to a newer wf build"),
            "{which}: {reply}"
        );
        let status = mcp.child.wait().unwrap();
        assert_eq!(status.code(), Some(75), "{which}: {status:?}");
        let mut more = String::new();
        mcp.stdout.read_line(&mut more).unwrap();
        assert_eq!(more, "", "{which}");
    }
}

#[test]
fn an_owners_session_ended_by_a_signal_stops_its_jobs() {
    for (name, number) in [("TERM", 15), ("INT", 2), ("HUP", 1)] {
        let checkout = Checkout::new();
        let mut mcp = checkout.mcp();
        let slow = mcp.started_job("count_slowly");
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &mcp.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let status = mcp.child.wait().unwrap();
        assert_eq!(status.code(), Some(128 + number), "{name}: {status:?}");
        assert_eq!(checkout.job_state(slow), "stopping", "{name}");
    }
}

const ASKED_TO_STOP_WITHIN: Duration = Duration::from_millis(200);
const GONE_WITHIN: Duration = Duration::from_millis(500);
const TRIES_ON_A_BUSY_MACHINE: usize = 5;

#[derive(Debug, Clone, Copy)]
enum Closes {
    ByASignal,
    ItsInput,
}

#[derive(Debug)]
struct Closed {
    asked_to_stop_after: Duration,
    gone_after: Duration,
    code: Option<i32>,
}

impl Closed {
    fn in_time(&self) -> bool {
        self.asked_to_stop_after <= ASKED_TO_STOP_WITHIN && self.gone_after <= GONE_WITHIN
    }
}

fn running_jobs(database: &rusqlite::Connection) -> i64 {
    database
        .prepare_cached("SELECT COUNT(*) FROM job WHERE state IN ('launching', 'running')")
        .unwrap()
        .query_row([], |row| row.get(0))
        .unwrap()
}

fn closed(checkout: &Checkout, mcp: &mut Mcp, how: Closes) -> Closed {
    let database = checkout.database().unwrap();
    assert_ne!(running_jobs(&database), 0);
    let began = os::call_began();
    match how {
        Closes::ByASignal => {
            let sent = Command::new("kill")
                .args(["-TERM", &mcp.child.id().to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
        }
        Closes::ItsInput => drop(mcp.stdin.take()),
    }
    let mut asked_to_stop_after = None;
    loop {
        let ended = mcp.child.try_wait().unwrap();
        if asked_to_stop_after.is_none() && running_jobs(&database) == 0 {
            asked_to_stop_after = Some(began.elapsed());
        }
        if let Some(status) = ended {
            return Closed {
                asked_to_stop_after: asked_to_stop_after
                    .expect("the server ended without asking its jobs to stop"),
                gone_after: began.elapsed(),
                code: status.code(),
            };
        }
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "the server is still there: {how:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn closes_in_time(how: Closes, mut close: impl FnMut() -> Closed) {
    let mut seen = Vec::new();
    for _ in 0..TRIES_ON_A_BUSY_MACHINE {
        let closed = close();
        let code = match how {
            Closes::ByASignal => 128 + 15,
            Closes::ItsInput => 0,
        };
        assert_eq!(closed.code, Some(code), "{closed:?}");
        if closed.in_time() {
            return;
        }
        seen.push(closed);
    }
    panic!("never in time: {seen:?}");
}

fn makes_a_pipe(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

fn closes_in_time_during(tool: &str, arguments: &Value) {
    for how in [Closes::ByASignal, Closes::ItsInput] {
        closes_in_time(how, || {
            let checkout = Checkout::new();
            let notes = checkout.root.join("notes.txt");
            std::fs::remove_file(&notes).unwrap();
            makes_a_pipe(&notes);
            let mut mcp = checkout.mcp();
            if tool != "run_check" {
                mcp.started_job("count_slowly");
            }
            mcp.send_at_once(&[(tool, arguments.clone())]);
            let database = checkout.database().unwrap();
            wait_for("a job to run", || running_jobs(&database) == 1);
            std::thread::sleep(Duration::from_millis(300));
            closed(&checkout, &mut mcp, how)
        });
    }
}

#[test]
fn a_session_closed_while_a_check_waits_asks_its_jobs_to_stop_and_is_gone_at_once() {
    closes_in_time_during("run_check", &json!({"check": "has_notes"}));
}

#[test]
fn a_session_closed_while_a_tool_hangs_asks_its_jobs_to_stop_and_is_gone_at_once() {
    closes_in_time_during("count_words", &json!({"path": "notes.txt"}));
}

#[test]
fn a_check_two_sessions_wait_for_is_one_job_that_outlives_the_first_and_stops_with_the_last() {
    let checkout = Checkout::new();
    let notes = checkout.root.join("notes.txt");
    let pipe = checkout.root.with_file_name("notes-pipe");
    makes_a_pipe(&pipe);
    let look = json!({"check": "has_notes", "wait_seconds": 0});
    let asks = |mcp: &mut Mcp, whose: &str| {
        let (refused, text) = mcp.call("run_check", look.clone());
        assert!(!refused && text.contains("is still running: "), "{text}");
        assert!(text.contains(whose), "{text}");
    };
    let both = || {
        std::fs::remove_file(&notes).unwrap();
        std::os::unix::fs::symlink(&pipe, &notes).unwrap();
        let (mut first, mut second) = (checkout.mcp(), checkout.mcp());
        asks(&mut first, "or when this session ends");
        asks(&mut second, "or once no session waits for it");
        (first, second)
    };
    let (first, mut second) = both();
    assert_eq!(checkout.jobs().len(), 1);
    first.end_session();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(checkout.job_state(1), "running");
    std::fs::remove_file(&notes).unwrap();
    std::fs::write(&notes, "two notes\n").unwrap();
    std::fs::write(&pipe, "read once\n").unwrap();
    let ended = checkout.factory(&["job", "wait", "1", "--timeout", "30s"]);
    assert!(ended.status.success(), "{ended:?}");
    let (refused, text) = second.call("run_check", json!({"check": "has_notes"}));
    assert!(!refused, "{text}");
    assert!(
        text.contains("the check has_notes passed.")
            && text.contains(" Full output for job 1 is in "),
        "{text}"
    );
    second.end_session();

    let (first, second) = both();
    assert_eq!(checkout.jobs().len(), 2);
    first.end_session();
    assert_eq!(checkout.job_state(2), "running");
    second.end_session();
    wait_for("the job to stop with the last session", || {
        checkout.job_state(2) != "running"
    });
}

const STARTS_LATE: &str = r#"#!/bin/sh
case "$*" in *"sleep 30"*) ;; *) exec "$REAL_SYSTEMD_RUN" "$@" ;; esac
touch "$LAUNCHES/asked"
sleep 1.5
"$REAL_SYSTEMD_RUN" "$@" >/dev/null 2>&1
echo $? > "$LAUNCHES/answered"
"#;
const STOPPED_WITHIN: Duration = Duration::from_secs(10);

fn is_active(service: &str) -> bool {
    let said = Command::new("systemctl")
        .args(["--user", "is-active", &format!("{service}.service")])
        .output()
        .unwrap();
    said.status.success()
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "puts a program in place of systemd-run"
)]
fn a_job_still_being_launched_as_its_session_closes_is_stopped_once_it_starts() {
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("systemd-run"))
        .find(|program| program.is_file())
        .unwrap();
    for how in [Closes::ByASignal, Closes::ItsInput] {
        let checkout = Checkout::new();
        let launches = checkout.root.parent().unwrap().join("launches");
        std::fs::create_dir_all(&launches).unwrap();
        os::write_program(launches.join("systemd-run"), STARTS_LATE).unwrap();
        let mut command = command_in_world(FACTORY, world_of(&checkout.root));
        command
            .arg("mcp")
            .env("PATH", format!("{}:{path}", launches.display()))
            .env("REAL_SYSTEMD_RUN", &real)
            .env("LAUNCHES", &launches);
        let mut mcp = mcp_from(command, &checkout.root, None);
        mcp.send_at_once(&[("start_job", json!({"name": "count_slowly"}))]);
        wait_for("the launch", || launches.join("asked").exists());
        closed(&checkout, &mut mcp, how);
        assert!(
            !launches.join("answered").exists(),
            "the server ends before the job starts: {how:?}"
        );

        wait_for("the job to start", || {
            std::fs::read_to_string(launches.join("answered"))
                .is_ok_and(|answered| !answered.is_empty())
        });
        let answered = std::fs::read_to_string(launches.join("answered")).unwrap();
        assert_eq!(answered.trim(), "0", "the service manager started the job");
        let service: String = rusqlite::Connection::open(checkout.state_dir().join("state.db"))
            .unwrap()
            .query_row("SELECT name FROM job", [], |row| row.get(0))
            .unwrap();
        let started = os::call_began();
        while is_active(&service) {
            assert!(
                started.elapsed() < STOPPED_WITHIN,
                "the job runs on without its session: {how:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn logged_of_sessions(checkout: &Checkout, name: &str) -> Vec<String> {
    let log = rusqlite::Connection::open(checkout.state_dir().join("log.db")).unwrap();
    let mut read = log
        .prepare(
            "SELECT json_extract(fields, '$.owner_session') FROM event WHERE name = ?1 ORDER BY id",
        )
        .unwrap();
    read.query_map([name], |row| {
        Ok(row.get::<_, Option<String>>(0)?.unwrap_or_default())
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

#[test]
fn a_transcript_slow_to_read_holds_up_neither_the_end_nor_the_next_server_and_is_copied_once() {
    let session = "0193b3c4-slow-transcript";
    let how = Closes::ByASignal;
    closes_in_time(how, || {
        let checkout = Checkout::new();
        let config = checkout.root.parent().unwrap().join("claude");
        let folder = config.join("projects/a-folder");
        std::fs::create_dir_all(&folder).unwrap();
        let transcript = folder.join(format!("{session}.jsonl"));
        makes_a_pipe(&transcript);
        let serves = || {
            let mut command = command_in_world(FACTORY, world_of(&checkout.root));
            command.arg("mcp").env("CLAUDE_CONFIG_DIR", &config);
            mcp_from(command, &checkout.root, Some(session))
        };
        let mut first = serves();
        first.started_job("count_slowly");
        let called_at = wf::SystemClock.now();
        std::thread::sleep(Duration::from_millis(5));
        let closed = closed(&checkout, &mut first, how);

        let mut next = serves();
        names(&mut next);
        assert_eq!(
            logged_of_sessions(&checkout, "mcp.session_lock_not_held"),
            [""; 0],
            "the next server takes the session's lock while the calls are still copied"
        );
        let servers = logged_of_sessions(&checkout, "mcp.owner_session_started");
        assert_eq!(
            logged_of_sessions(&checkout, "mcp.owner_session_ended"),
            servers[..1]
        );
        assert_eq!(logged_of_sessions(&checkout, "owner_session.tool"), [""; 0]);

        let line = json!({
            "type": "assistant", "isSidechain": false, "sessionId": session,
            "timestamp": called_at.to_string(),
            "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": "git log"}}]}
        });
        std::fs::write(&transcript, format!("{line}\n")).unwrap();
        wait_for("the calls to be copied", || {
            !logged_of_sessions(&checkout, "owner_session.ended").is_empty()
        });
        std::fs::remove_file(&transcript).unwrap();
        std::fs::write(&transcript, format!("{line}\n")).unwrap();
        next.end_session();
        wait_for("the next server's calls to be copied", || {
            logged_of_sessions(&checkout, "owner_session.ended") == servers
        });
        assert_eq!(
            logged_of_sessions(&checkout, "owner_session.tool"),
            servers[..1],
            "each call is copied once, under the session it ran in"
        );
        closed
    });
}

#[test]
fn an_owners_session_in_a_worktree_works_its_own_checkout_with_the_main_checkouts_state() {
    let checkout = Checkout::new();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(args)
            .current_dir(&checkout.root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["add", "notes.txt"]);
    git(&["commit", "-q", "-m", "notes"]);
    let worktree = checkout.root.parent().unwrap().join("side");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        worktree.to_str().unwrap(),
    ]);
    std::fs::write(worktree.join("notes.txt"), "only two\n").unwrap();
    let mut mcp = mcp_in(&worktree);
    assert!(
        mcp.instructions.contains(&format!(
            "the state directory {} and",
            checkout.state_dir().display()
        )),
        "{}",
        mcp.instructions
    );
    let (refused, text) = mcp.call("count_words", json!({"path": "notes.txt"}));
    assert!(!refused, "{text}");
    assert_eq!(
        text,
        format!("notes.txt has 2 words, in {}", worktree.display())
    );
    assert!(!worktree.join(".wf").exists());

    let mut in_the_main_one = checkout.mcp();
    let mut asks = |check: &str, directory: Option<&Path>| {
        let mut arguments = json!({"check": check});
        if let Some(directory) = directory {
            arguments["directory"] = json!(directory);
        }
        in_the_main_one.call("run_check", arguments)
    };
    std::fs::write(worktree.join("notes.txt"), "none\n").unwrap();
    let (refused, failed) = asks("has_notes", Some(&worktree));
    assert!(!refused, "{failed}");
    let failed = after_asking_to_give_again(&worktree, &checkout.root, &failed);
    assert!(failed.starts_with("the check has_notes failed: exit 1."));
    let (refused, needed) = asks("needed", Some(&worktree));
    assert!(!refused, "{needed}");
    after_asking_to_give_again(&worktree, &checkout.root, &needed);
    let (refused, passed) = asks("has_notes", None);
    let (tree, passed) = passed.split_once('\n').unwrap();
    assert!(!refused && passed.starts_with("the check has_notes passed."));
    assert!(
        tree.starts_with(&format!(
            "About the work tree {}. ",
            checkout.root.display()
        )) && tree.contains(&format!("in {}. ", worktree.display())),
        "{tree}"
    );
    for check in ["has_notes", "needed"] {
        let (refused, text) = asks(check, Some(Path::new("/")));
        assert!(
            refused && text.contains("/ is not one: give one of "),
            "{text}"
        );
    }
}

#[test]
fn the_server_that_replaces_a_killed_one_for_the_same_session_reaches_its_jobs_and_ends_them_with_it()
 {
    let checkout = Checkout::new();
    let session = "0193b3c4-owner-session";
    let mut first = mcp_of_session(&checkout.root, Some(session));
    let slow = first.started_job("count_slowly");
    drop(first);
    let mut replaced = mcp_of_session(&checkout.root, Some(session));
    let (refused, text) = replaced.call("job", json!({"id": slow, "wait_seconds": 0}));
    assert!(!refused, "{text}");
    let (refused, text) = replaced.call("start_job", json!({"name": "count_slowly"}));
    assert!(!refused, "{text}");
    assert!(
        text.starts_with(&format!(
            "not started again: the job count_slowly is still running as job {slow}"
        )),
        "{text}"
    );
    let mut inside_the_thread = mcp_of_session(&checkout.root, Some(session));
    let (refused, text) = inside_the_thread.call("job", json!({"id": slow, "wait_seconds": 0}));
    assert!(refused, "{text}");
    inside_the_thread.end_session();
    assert_eq!(checkout.job_state(slow), "running");
    replaced.end_session();
    wait_for("the job to end with the session that took it over", || {
        checkout.job_state(slow) != "running"
    });
}

#[test]
fn a_failed_check_names_its_fix_which_mends_only_files_of_the_change_once_it_is_started() {
    let checkout = Checkout::new();
    let write = |name: &str, text: &str| std::fs::write(checkout.root.join(name), text).unwrap();
    let read = |name: &str| std::fs::read_to_string(checkout.root.join(name)).unwrap();
    commits_all_but_its_notes(&checkout);
    write("outside.txt", "left alone  \n");
    commits_all_but_its_notes(&checkout);
    let branch = Command::new("git")
        .args(["checkout", "-q", "-b", "work"])
        .current_dir(&checkout.root)
        .output()
        .unwrap();
    assert!(branch.status.success(), "{branch:?}");
    let of_the_change = ["a b.txt", "-e.txt", "it's 100% $HOME.txt"];
    for name in of_the_change {
        write(name, "mended  \n");
    }
    write("page.md", "two spaces break a line  \n");

    let mut mcp = mcp_with_a_fix(&checkout);
    let check = json!({"check": "no_trailing_spaces"});
    let (refused, failed) = mcp.call("run_check", check.clone());
    assert!(
        !refused
            && failed.contains("failed: exit 1")
            && failed.contains("start_job with name cut_trailing_spaces"),
        "{failed}"
    );
    assert_eq!(checkout.jobs().len(), 1, "the fix started by itself");
    assert_eq!(read("a b.txt"), "mended  \n");

    let id = mcp.started_job("cut_trailing_spaces");
    let (refused, ended) = mcp.call("job", json!({"id": id}));
    assert!(!refused && ended.contains("succeeded"), "{ended}");
    for name in of_the_change {
        assert_eq!(read(name), "mended\n", "{name}");
        assert!(ended.contains(&format!("\n- {name}\n")), "{ended}");
    }
    assert_eq!(read("outside.txt"), "left alone  \n");
    assert_eq!(read("page.md"), "two spaces break a line  \n");
    assert!(
        !ended.contains("outside.txt") && !ended.contains("page.md"),
        "{ended}"
    );

    let (_, again) = mcp.call("run_check", check);
    assert!(
        again.contains("failed: exit 1")
            && again.contains("outside.txt")
            && !again.contains("a b.txt"),
        "{again}"
    );
    for (arguments, says) in [
        (
            json!({"name": "cut_trailing_spaces", "target": "outside.txt"}),
            "takes no target",
        ),
        (
            json!({"name": "count_notes", "directory": "."}),
            "is for the fix of a check",
        ),
    ] {
        let (refused, said) = mcp.call("start_job", arguments);
        assert!(refused && said.contains(says), "{said}");
    }
}

fn with_a_failing_file_in_both_trees(checkout: &Checkout, elsewhere: &Path) -> PathBuf {
    commits_all_but_its_notes(checkout);
    let tree = elsewhere.canonicalize().unwrap().join("tree");
    let made = Command::new("git")
        .args(["worktree", "add", "-q", "-b", "work"])
        .arg(&tree)
        .current_dir(&checkout.root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    for root in [&tree, &checkout.root] {
        std::fs::write(root.join("new.txt"), "mended  \n").unwrap();
    }
    tree
}

fn mcp_with_a_fix(checkout: &Checkout) -> Mcp {
    let mut command = command_in_world(FACTORY, world_of(&checkout.root));
    command.arg("mcp").env("TOOL_FACTORY_FIXES_A_CHECK", "1");
    mcp_from(command, &checkout.root, None)
}

#[test]
fn the_fix_of_a_check_is_logged_among_the_jobs_an_owners_session_was_offered() {
    let checkout = Checkout::new();
    let mut mcp = mcp_with_a_fix(&checkout);
    mcp.request("tools/list", json!({}));
    mcp.end_session();
    let logged = checkout.factory(&["--json", "log", "--name", "tools.offered"]);
    let offered: Vec<Value> = serde_json::from_slice(&logged.stdout).unwrap();
    let names = |field: &str| -> Vec<String> {
        serde_json::from_str(offered[0]["fields"][field].as_str().unwrap()).unwrap()
    };
    assert!(names("checks").contains(&String::from("no_trailing_spaces")));
    assert!(names("jobs").contains(&String::from("cut_trailing_spaces")));
}

fn names_the_fix_for(tree: &Path, answer: &str) -> bool {
    answer.contains("start_job with name cut_trailing_spaces")
        && answer.contains(&format!("give start_job the directory {}", tree.display()))
}

#[test]
fn the_fix_of_a_check_that_failed_in_another_work_tree_mends_that_tree_and_not_the_checkout() {
    let checkout = Checkout::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let tree = with_a_failing_file_in_both_trees(&checkout, elsewhere.path());
    let mut mcp = mcp_with_a_fix(&checkout);
    let (_, failed) = mcp.call(
        "run_check",
        json!({"check": "no_trailing_spaces", "directory": tree}),
    );
    assert!(names_the_fix_for(&tree, &failed), "{failed}");
    let (refused, started) = mcp.call(
        "start_job",
        json!({"name": "cut_trailing_spaces", "directory": tree}),
    );
    assert!(
        !refused && started.contains(&format!("It works in {}.", tree.display())),
        "{started}"
    );
    let (_, ended) = mcp.call("job", json!({"id": 2}));
    assert!(ended.contains("\n- new.txt\n"), "{ended}");
    let read = |root: &Path| std::fs::read_to_string(root.join("new.txt")).unwrap();
    assert_eq!(read(&tree), "mended\n");
    assert_eq!(read(&checkout.root), "mended  \n");
}

#[test]
fn a_failure_already_on_record_in_another_work_tree_names_that_tree_for_its_fix() {
    let checkout = Checkout::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let tree = with_a_failing_file_in_both_trees(&checkout, elsewhere.path());
    let mut first = mcp_with_a_fix(&checkout);
    let (_, failed) = first.call(
        "run_check",
        json!({"check": "no_trailing_spaces", "directory": tree}),
    );
    assert!(failed.contains("failed: exit 1"), "{failed}");
    let needed = json!({"check": "needed", "directory": tree});
    for mut session in [first, mcp_with_a_fix(&checkout)] {
        let (_, told) = session.call("run_check", needed.clone());
        assert!(
            told.contains("no_trailing_spaces was not run again")
                && names_the_fix_for(&tree, &told),
            "{told}"
        );
    }
    assert_eq!(checkout.jobs().len(), 1);
}

#[test]
fn the_tool_and_the_command_name_the_checks_the_change_calls_for_in_the_same_words() {
    let checkout = Checkout::new();
    let git = |args: &[&str]| {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&checkout.root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    };
    std::fs::write(checkout.root.join(".gitignore"), ".wf\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "work"]);
    let command = |args: &[&str]| {
        let ran = checkout.factory(args);
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let mut mcp = checkout.mcp();
    let mut same = |says: &str| {
        let (refused, told) = mcp.call("needed_checks", json!({}));
        assert!(!refused && told.contains(says), "{told}");
        assert_eq!(command(&["needed-checks"]).trim_end(), told);
        let (refused, told) = mcp.call("verified", json!({}));
        assert!(!refused, "{told}");
        assert_eq!(command(&["verified"]).trim_end(), told);
        let (refused, told) = mcp.call("verified", json!({"pull_request": true}));
        assert!(!refused, "{told}");
        assert_eq!(command(&["verified", "--pull-request"]).trim_end(), told);
    };
    same("no check is called for");
    std::fs::write(checkout.root.join("notes.txt"), "one\n").unwrap();
    git(&["commit", "-q", "-a", "-m", "the change"]);
    same("- has_notes, called for by every change, here notes.txt: never ran on these files");
    let said: Value = serde_json::from_str(&command(&["--json", "needed-checks"])).unwrap();
    assert_eq!(said["checks"][0]["check"], "has_notes");
    assert_eq!(said["checks"][0]["verdict"], "never_ran");
    assert_eq!(said["checks"][0]["called_for_by"], json!(["notes.txt"]));

    let (_, failed) = mcp.call("run_check", json!({"check": "has_notes"}));
    assert!(failed.contains("failed: exit 1"), "{failed}");
    let (_, told) = mcp.call("needed_checks", json!({}));
    assert!(
        told.contains("failed on these files, as job 1 at"),
        "{told}"
    );
    let (refused, told) = mcp.call("run_check", json!({"check": "needed"}));
    assert!(
        !refused
            && after_naming(&checkout.root, &told).starts_with("Checks this change calls for: 1. ")
            && told.contains("- the check has_notes was not run again: it already failed"),
        "{told}"
    );
    assert_eq!(checkout.jobs().len(), 1);
    for (arguments, says) in [
        (
            json!({"check": "needed", "restart": true}),
            "with its own name and restart",
        ),
        (
            json!({"check": "has_notes", "go_on": true}),
            "go_on is for needed",
        ),
    ] {
        let (refused, told) = mcp.call("run_check", arguments);
        assert!(refused && told.contains(says), "{told}");
    }
    let (_, told) = mcp.call("verified", json!({}));
    assert!(
        told.starts_with("Nothing about these changes was checked")
            && told.contains("Failed:\n- has_notes: failed at "),
        "{told}"
    );
    let said: Value = serde_json::from_str(&command(&["--json", "verified"])).unwrap();
    assert_eq!(
        said["failed"][0]["why"], "exit 1",
        "the command reads from the store which files the session's run was on: {said}"
    );
    assert_eq!(command(&["verified"]).trim_end(), told);
}

fn commits_all_but_its_notes(checkout: &Checkout) {
    std::fs::write(checkout.root.join(".gitignore"), ".wf\nnotes.txt\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", "files"]] {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&checkout.root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
}

fn answered(ran: &Output) -> (Option<i32>, String) {
    let said = String::from_utf8(ran.stdout.clone()).unwrap();
    (ran.status.code(), said)
}

#[test]
fn a_check_run_by_name_exits_with_its_verdict_which_checks_and_the_sessions_tool_then_know() {
    let checkout = Checkout::new();
    commits_all_but_its_notes(&checkout);
    let checks = || answered(&checkout.factory(&["checks", "--at", "HEAD"])).1;
    let (code, said) = answered(&checkout.factory(&["run-check", "has_notes"]));
    assert_eq!(code, Some(0), "{said}");
    let output = checkout.state_dir().join("jobs/1.out");
    assert!(
        said.starts_with(&format!(
            "started the check has_notes as job 1\noutput: {}\nthe check has_notes passed.",
            output.display()
        )),
        "{said}"
    );
    assert!(!said.contains("four five six"), "{said}");
    assert!(
        checks().contains("  has_notes, run with no unit as sh -c 'cat notes.txt && grep -q two notes.txt': pass on this commit (job 1)"),
        "{}",
        checks()
    );

    let (refused, told) = checkout
        .mcp()
        .call("run_check", json!({"check": "has_notes"}));
    assert!(
        !refused && told.contains("it already passed on exactly these files"),
        "{told}"
    );
    let (code, said) = answered(&checkout.factory(&["run-check", "has_notes"]));
    assert_eq!(code, Some(0), "{said}");
    assert!(
        said.contains("was not run: it already passed") && said.contains(", as job 1."),
        "{said}"
    );
    assert_eq!(checkout.jobs().len(), 1);
    std::fs::write(checkout.root.join("notes.txt"), "only this\n").unwrap();
    let (code, said) = answered(&checkout.factory(&["run-check", "has_notes", "--restart"]));
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("the check has_notes failed: exit 1.")
            && said.contains("\nonly this\n\nBefore this failure, has_notes passed at ")
            && said.contains(
                ", as job 1, on this branch or in this work tree. Nothing changed between "
            )
            && said.contains("\n\nThe files has_notes failed on are exactly those of commit ")
            && said.contains(
                "A file git ignores, or something outside this checkout, still may have."
            ),
        "{said}"
    );
    assert!(
        checks().contains("  has_notes, run with no unit as sh -c 'cat notes.txt && grep -q two notes.txt': fail on this commit (job 2)"),
        "{}",
        checks()
    );
}

#[test]
fn a_check_with_no_verdict_or_no_such_name_exits_2_and_says_why() {
    let checkout = Checkout::new();
    let run = |args: &[&str]| {
        checkout
            .command(args)
            .env("TOOL_FACTORY_PROVES_NEW_TESTS", "1")
            .output()
            .unwrap()
    };
    let (code, said) = answered(&run(&["--json", "run-check", "starts_nothing"]));
    assert_eq!(code, Some(2), "{said}");
    let lines: Vec<Value> = said
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{said}");
    assert_eq!(lines[0]["job"], lines[1]["job"]);
    assert_eq!(lines[1]["verdict"], "no_verdict");
    assert_eq!(lines[1]["exit_code"], 2);
    let words = lines[1]["in_words"].as_str().unwrap();
    let last = words.lines().last().unwrap();
    assert!(
        last.starts_with("no verdict: ") && last.contains("no-such-program"),
        "{said}"
    );

    let before = checkout.jobs().len();
    let ran = run(&["run-check", "has_note"]);
    assert_eq!(ran.status.code(), Some(2), "{ran:?}");
    let refused = String::from_utf8(ran.stderr).unwrap();
    assert!(
        refused.contains("\"has_note\" is not a check of this factory")
            && refused.contains("has_notes, run_tests, starts_nothing"),
        "{refused}"
    );
    assert_eq!(checkout.jobs().len(), before);
}

#[test]
fn a_check_that_needs_an_install_names_the_job_and_runs_on_the_same_files_once_it_is_done() {
    let checkout = Checkout::new();
    std::fs::write(checkout.root.join("packages.lock"), "one 1.0\n").unwrap();
    std::fs::write(checkout.root.join(".git/info/exclude"), "installed/\n").unwrap();
    let command = |args: &[&str]| {
        let mut command = checkout.command(args);
        command.env("TOOL_FACTORY_NEEDS_INSTALLING", "1");
        command
    };
    let by_name = || answered(&command(&["run-check", "types"]).output().unwrap());
    let (code, said) = by_name();
    assert_eq!(code, Some(2), "{said}");
    assert!(
        said.contains("gave no verdict and did not run")
            && said.contains("its last line is: packages.lock is not what is installed")
            && said.contains("run `sh -c 'mkdir -p installed && cp packages.lock installed/'` in"),
        "{said}"
    );
    assert_eq!(checkout.jobs().len(), 0);

    let mut mcp = mcp_from(command(&["mcp"]), &checkout.root, None);
    let (refused, told) = mcp.call("run_check", json!({"check": "types"}));
    assert!(
        !refused && told.contains("start the job install with start_job"),
        "{told}"
    );
    assert_eq!(checkout.jobs().len(), 0);
    let (_, started) = mcp.call("start_job", json!({"name": "install"}));
    assert!(
        started.contains("started the job install as job 1"),
        "{started}"
    );
    let (_, ended) = mcp.call("job", json!({"id": 1}));
    assert!(ended.contains("succeeded"), "{ended}");
    let (_, told) = mcp.call("run_check", json!({"check": "types"}));
    assert!(told.contains("the check types passed."), "{told}");
    assert_eq!(checkout.jobs().len(), 2);

    std::fs::write(checkout.root.join("notes.txt"), "only this\n").unwrap();
    let (code, said) = by_name();
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("the check types failed: exit 1."), "{said}");
}

#[test]
fn a_signal_to_a_check_run_by_name_stops_the_check() {
    let checkout = Checkout::new();
    let notes = checkout.root.join("notes.txt");
    std::fs::remove_file(&notes).unwrap();
    let made = Command::new("mkfifo").arg(&notes).status().unwrap();
    assert!(made.success());
    let mut run = checkout
        .command(&["run-check", "has_notes"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(run.stdout.take().unwrap()).lines();
    let started = said.next().unwrap().unwrap();
    assert_eq!(started, "started the check has_notes as job 1");
    let sent = Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    assert_eq!(run.wait().unwrap().code(), Some(130));
    let last = said.last().unwrap().unwrap();
    assert_eq!(
        last,
        "the check has_notes: signal 2 stopped it: job 1 ends with no verdict"
    );
    assert_eq!(checkout.job_state(1), "stopping");
}

const THREAD: &str = "a-thread";
const PARENT: &str = "the-parent";
const CHILD: &str = "the-child";
const LAUNCHED_BY: &str = "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS";
const RUNS_ON_AFTER_ITS_SERVER: &str = "\"$@\"; exec sleep 60";
const ENDS_WITH_ITS_SERVER: &str = "\"$@\"; exit";

fn in_the_thread(mut command: Command, checkout: &Checkout, session: &str) -> Mcp {
    command
        .current_dir(&checkout.root)
        .envs([
            ("T3CODE_THREAD_ID", THREAD),
            ("CLAUDE_CODE_SESSION_ID", session),
        ])
        .env_remove("WF_STATE_DIR")
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT");
    initialized(command, &checkout.root)
}

fn of_this_process(checkout: &Checkout, session: &str) -> Mcp {
    in_the_thread(checkout.command(&["mcp"]), checkout, session)
}

fn of_an_app_below(checkout: &Checkout) -> Command {
    let mut command = command_in_world("sh", world_of(&checkout.root));
    command.args(["-c", ENDS_WITH_ITS_SERVER, "sh", FACTORY, "mcp"]);
    command
}

fn of_an_app_apart(checkout: &Checkout, script: &str) -> Command {
    let mut command = command_in_world("setsid", world_of(&checkout.root));
    command.args(["-f", "sh", "-c", script, "sh", FACTORY, "mcp"]);
    command
}

fn parents_on_record(checkout: &Checkout) -> Vec<(String, Option<String>)> {
    rusqlite::Connection::open(checkout.state_dir().join("state.db"))
        .unwrap()
        .prepare("SELECT session, parent FROM opened_session ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn is_told_it_is_a_child(mcp: &Mcp) -> bool {
    let told = format!("Another session, {PARENT}, started this one: taking a unit belongs to");
    mcp.instructions
        .lines()
        .filter(|line| line.starts_with(&told))
        .count()
        == 1
}

fn runs(checkout: &Checkout, job: u64) -> bool {
    matches!(checkout.job_state(job).as_str(), "running" | "launching")
}

fn has_stopped(checkout: &Checkout, job: u64) {
    wait_for("the end of the job", || {
        matches!(checkout.job_state(job).as_str(), "stopping" | "stopped")
    });
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn another_session_id_beside_the_threads_running_session_is_enough_to_know_a_child() {
    let checkout = Checkout::new();
    let apart = of_an_app_apart(&checkout, RUNS_ON_AFTER_ITS_SERVER);
    let mut first = in_the_thread(apart, &checkout, PARENT);
    let parents = first.started_job("count_slowly");
    let mut child = in_the_thread(
        of_an_app_apart(&checkout, ENDS_WITH_ITS_SERVER),
        &checkout,
        CHILD,
    );
    assert!(is_told_it_is_a_child(&child), "{}", child.instructions);
    let childs = child.started_job("count_slowly");
    child.end_session();
    has_stopped(&checkout, childs);
    assert!(runs(&checkout, parents));
}

#[test]
fn the_ids_an_app_names_as_launching_a_session_make_it_a_child_unless_they_are_its_own() {
    for (listed, is_a_child) in [
        (CHILD.to_owned(), false),
        (format!("{PARENT},{CHILD}"), true),
    ] {
        let checkout = Checkout::new();
        let mut command = checkout.command(&["mcp"]);
        command.env(LAUNCHED_BY, &listed);
        let mcp = in_the_thread(command, &checkout, CHILD);
        assert_eq!(is_told_it_is_a_child(&mcp), is_a_child, "{listed}");
    }
}

struct Detached(rustix::process::Pid);

impl Drop for Detached {
    fn drop(&mut self) {
        let _ = rustix::process::kill_process(self.0, rustix::process::Signal::KILL);
    }
}

fn app_apart_recorded_by_its_hook_alone(checkout: &Checkout, session: &str) -> Detached {
    let started = command_in_world("setsid", world_of(&checkout.root))
        .args(["-f", "sh", "-c", "echo $$; exec sleep 60 >/dev/null 2>&1"])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    let pid = String::from_utf8(started.stdout).unwrap().trim().to_owned();
    let app = Detached(rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap());
    let mut hook = checkout
        .command(&["hook", "claude-code"])
        .env("CLAUDE_PID", &pid)
        .env("T3CODE_THREAD_ID", THREAD)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let event = session_start(checkout, session);
    let mut stdin = hook.stdin.take().unwrap();
    stdin.write_all(event.as_bytes()).unwrap();
    drop(stdin);
    assert!(hook.wait().unwrap().success());
    app
}

fn session_start(checkout: &Checkout, session: &str) -> String {
    json!({
        "session_id": session,
        "hook_event_name": "SessionStart",
        "source": "startup",
        "cwd": checkout.root,
    })
    .to_string()
}

fn speaks_for_the_thread(mcp: &Mcp) -> bool {
    mcp.instructions
        .contains("To work one of the factory's units in this session, call take")
}

fn of_codex(checkout: &Checkout, hooks_say: Option<&str>) -> Mcp {
    let codex = checkout.root.with_file_name("codex");
    if !codex.exists() {
        std::os::unix::fs::symlink("/bin/sh", &codex).unwrap();
    }
    let script = match hooks_say {
        Some(_) => "printf %s \"$EVENT\" | \"$0\" hook codex >/dev/null; \"$0\" mcp; exit",
        None => "\"$0\" mcp; exit",
    };
    let mut command = command_in_world(&codex, world_of(&checkout.root));
    command
        .args(["-c", script, FACTORY])
        .env(
            "EVENT",
            session_start(checkout, hooks_say.unwrap_or_default()),
        )
        .env("T3CODE_THREAD_ID", THREAD)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("WF_STATE_DIR")
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT");
    initialized(command, &checkout.root)
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn a_codex_session_its_hook_recorded_below_the_parents_app_is_its_child_on_record_too() {
    let checkout = Checkout::new();
    drop(of_this_process(&checkout, PARENT));
    let child = of_codex(&checkout, Some(CHILD));
    assert!(is_told_it_is_a_child(&child), "{}", child.instructions);
    assert_eq!(
        parents_on_record(&checkout),
        [
            (PARENT.to_owned(), None),
            (CHILD.to_owned(), Some(PARENT.to_owned()))
        ]
    );
}

#[test]
fn a_codex_session_with_no_recorded_one_above_it_holds_as_its_thread() {
    for hooks_say in [None, Some("a-codex-session")] {
        let checkout = Checkout::new();
        let own = of_codex(&checkout, hooks_say);
        assert!(speaks_for_the_thread(&own), "{}", own.instructions);
        let recorded: Vec<_> = hooks_say
            .map(|session| (session.to_owned(), None))
            .into_iter()
            .collect();
        assert_eq!(parents_on_record(&checkout), recorded);
        own.end_session();
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc which process started a session"
)]
fn children_that_start_while_their_parents_server_is_down_leave_its_job_to_the_next_one() {
    let checkout = Checkout::new();
    let mut first = of_this_process(&checkout, PARENT);
    let parents = first.started_job("count_slowly");
    drop(first);
    let of_claude_code = in_the_thread(of_an_app_below(&checkout), &checkout, CHILD);
    let that_knows_no_session = of_codex(&checkout, None);
    let children = [of_claude_code, that_knows_no_session].map(|mut child| {
        assert!(is_told_it_is_a_child(&child), "{}", child.instructions);
        let childs = child.started_job("count_slowly");
        assert_ne!(childs, parents);
        let (refused, text) = child.call("job", json!({"id": parents, "wait_seconds": 0}));
        assert!(refused, "{text}");
        (child, childs)
    });

    let mut next = of_this_process(&checkout, PARENT);
    assert!(speaks_for_the_thread(&next), "{}", next.instructions);
    for (child, childs) in children {
        child.end_session();
        has_stopped(&checkout, childs);
    }
    assert!(runs(&checkout, parents));
    assert_eq!(next.started_job("count_slowly"), parents);
    assert_eq!(
        parents_on_record(&checkout),
        [
            (PARENT.to_owned(), None),
            (CHILD.to_owned(), Some(PARENT.to_owned()))
        ]
    );
    next.end_session();
    has_stopped(&checkout, parents);
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_parents_next_servers_are_no_children_of_a_child_its_hook_alone_recorded_also_after_a_clear() {
    let checkout = Checkout::new();
    let mut first = of_this_process(&checkout, PARENT);
    let job = first.started_job("count_slowly");
    drop(first);
    let _child = app_apart_recorded_by_its_hook_alone(&checkout, CHILD);
    let recorded = [PARENT, CHILD].map(|session| (session.to_owned(), None));
    assert_eq!(parents_on_record(&checkout), recorded);

    for session in [PARENT, "after-the-clear"] {
        let mut next = of_this_process(&checkout, session);
        assert!(
            parents_on_record(&checkout)
                .iter()
                .all(|(_, parent)| parent.is_none())
        );
        assert!(speaks_for_the_thread(&next), "{}", next.instructions);
        assert_eq!(next.started_job("count_slowly"), job, "{session}");
        if session != PARENT {
            next.end_session();
        }
    }
    has_stopped(&checkout, job);
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "opens a terminal with setsid")]
fn a_thread_whose_conversation_gets_a_new_id_in_a_new_process_is_no_child() {
    let checkout = Checkout::new();
    let apart = || of_an_app_apart(&checkout, ENDS_WITH_ITS_SERVER);
    in_the_thread(apart(), &checkout, PARENT).end_session();
    let in_a_new_process = in_the_thread(apart(), &checkout, "after-the-clear");
    assert!(
        speaks_for_the_thread(&in_a_new_process),
        "{}",
        in_a_new_process.instructions
    );
    assert!(
        parents_on_record(&checkout)
            .iter()
            .all(|(_, parent)| parent.is_none())
    );
}
