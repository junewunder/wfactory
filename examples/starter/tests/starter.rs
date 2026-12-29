#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const GROUND_RULES: &str = "Call where_work_stands before the first edit, so the work builds on what is already under way.";

struct World {
    dir: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let world = World {
            dir,
            home: top.join("home"),
            repo: top.join("repo"),
        };
        std::fs::create_dir_all(&world.home).unwrap();
        std::fs::create_dir_all(world.repo.join("examples/starter")).unwrap();
        std::fs::write(world.repo.join("examples/starter/Cargo.toml"), "").unwrap();
        world.git(&["init", "-q", "-b", "trunk"]);
        world
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .env("HOME", &self.home)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_starter"), self.dir.path());
        command
            .args(args)
            .current_dir(&self.repo)
            .env("HOME", &self.home)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env("CLAUDE_CODE_SESSION_ID", "synthetic-session");
        command
    }

    fn starter(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", said(&output));
        said(&output)
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> Output {
        let mut input = json!({"session_id": session, "cwd": self.repo, "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut hook = self
            .command(&["hook", "claude-code"])
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        hook.wait_with_output().unwrap()
    }

    fn owners_session(&self) -> OwnersSession {
        self.owners_session_on(None)
    }

    fn owners_session_on(&self, path: Option<&Path>) -> OwnersSession {
        let mut child = self
            .command(&["mcp"])
            .envs(path.map(|path| ("PATH", path)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut session = OwnersSession {
            child,
            stdin,
            stdout,
            next_id: 0,
            instructions: String::new(),
        };
        let initialized = session.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        session.instructions = initialized["result"]["instructions"]
            .as_str()
            .unwrap()
            .to_owned();
        session.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        session
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.command(&["job", "sweep"]).output();
    }
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

struct OwnersSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
    instructions: String,
}

impl OwnersSession {
    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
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

    fn call(&mut self, tool: &str, arguments: Value) -> String {
        let reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn tools(&mut self) -> Vec<Value> {
        self.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .clone()
    }
}

impl Drop for OwnersSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn install_and_mcp_install_set_a_repository_up_and_status_then_asks_for_neither() {
    let world = World::new();
    world.starter(&["install"]);
    let shim = read(&world.home.join(".local/bin/starter"));
    assert!(
        shim.contains("--manifest-path \"$top/examples/starter/Cargo.toml\" --bin starter -- "),
        "{shim}"
    );
    let before = world.starter(&["status"]);
    assert!(before.contains("mcp --install"), "{before}");
    world.starter(&["mcp", "--install"]);
    let file: Value = serde_json::from_str(&read(&world.repo.join(".mcp.json"))).unwrap();
    let entry = file["mcpServers"]["wf"].to_string();
    assert!(entry.contains("$top/examples/starter/mcp.sh"), "{entry}");
    let after = world.starter(&["status"]);
    assert!(!after.contains("mcp --install"), "{after}");
}

#[test]
fn an_owners_session_is_told_the_rule_and_offered_one_tool_and_one_job_but_no_take() {
    let world = World::new();
    let mut session = world.owners_session();
    assert!(
        session
            .instructions
            .contains(&format!("\n\n{GROUND_RULES}\n\n")),
        "{}",
        session.instructions
    );
    let tools = session.tools();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "past_answers",
            "start_job",
            "job",
            "where_work_stands",
            "run_by_person"
        ]
    );
    let start_job = tools
        .iter()
        .find(|tool| tool["name"] == "start_job")
        .unwrap();
    assert_eq!(
        start_job["inputSchema"]["properties"]["name"]["enum"],
        json!(["verify_objects"])
    );
}

#[test]
fn github_read_is_named_only_with_a_remote_that_gh_can_serve() {
    for (address, is_served) in [
        ("https://github.com/o/r.git", true),
        ("https://forge.example.test/o/r.git", false),
    ] {
        let world = World::new();
        world.git(&["remote", "add", "origin", address]);
        let mut session = world.owners_session();
        let is_told = session.instructions.contains("github_read");
        assert_eq!(is_told, is_served, "{address}: {}", session.instructions);
        let tools = session.tools();
        let is_offered = tools.iter().any(|tool| tool["name"] == "github_read");
        assert_eq!(is_offered, is_served, "{address}: {tools:?}");
        let described = world.starter(&["describe", "tools"]);
        assert_eq!(described.contains("github_read"), is_served, "{described}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn a_factory_that_works_no_unit_serves_its_tools_and_starts_without_claude() {
    let world = World::new();
    let bin = world.dir.path().join("no-claude");
    std::fs::create_dir(&bin).unwrap();
    let inherited = std::env::var_os("PATH").unwrap();
    for program in ["env", "git", "sh", "systemctl", "systemd-run"] {
        let found = std::env::split_paths(&inherited)
            .map(|dir| dir.join(program))
            .find(|path| path.exists())
            .unwrap();
        std::os::unix::fs::symlink(found, bin.join(program)).unwrap();
    }
    let mut session = world.owners_session_on(Some(&bin));
    let stands = session.call("where_work_stands", json!({}));
    assert!(stands.contains("trunk"), "{stands}");
    let lane = world
        .command(&["lane", "--name", "a", "--until-empty"])
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert!(lane.status.success(), "{}", said(&lane));
}

#[test]
fn the_tool_answers_from_the_checkout_before_and_after_its_first_commit() {
    let world = World::new();
    std::fs::write(world.repo.join("draft.txt"), "draft\n").unwrap();
    let mut session = world.owners_session();
    let unborn = session.call("where_work_stands", json!({}));
    assert!(
        unborn.starts_with(&format!("This checkout, {}:\n", world.repo.display())),
        "{unborn}"
    );
    assert!(unborn.contains("trunk\n"), "{unborn}");
    assert!(unborn.contains("?? draft.txt\n"), "{unborn}");
    world.git(&["add", "draft.txt"]);
    world.git(&[
        "-c",
        "user.name=Synthetic",
        "-c",
        "user.email=synthetic@example.invalid",
        "commit",
        "-q",
        "-m",
        "Add a draft",
    ]);
    world.git(&["worktree", "add", "-q", "-b", "elsewhere", "../elsewhere"]);
    let committed = session.call("where_work_stands", json!({}));
    assert!(!committed.contains("draft.txt"), "{committed}");
    assert!(committed.contains("[elsewhere]"), "{committed}");
}

#[test]
fn the_repositorys_own_command_says_what_the_tool_says_and_help_lists_it_beside_wfs() {
    let world = World::new();
    std::fs::write(world.repo.join("draft.txt"), "draft\n").unwrap();
    let help = world.starter(&["--help"]);
    for command in ["where-work-stands", "run-check"] {
        assert!(help.contains(&format!("\n  {command} ")), "{help}");
    }
    let shown = world.starter(&["where-work-stands"]);
    assert!(shown.contains("?? draft.txt\n"), "{shown}");
    let told = world.owners_session().call("where_work_stands", json!({}));
    assert_eq!(shown.trim_end(), told.trim_end());
}

#[test]
fn describe_lists_the_commands_of_the_starter_and_its_libraries_beside_the_tools() {
    let world = World::new();
    let files = |dir: &Path| {
        let found = Command::new("find").arg(dir).output().unwrap();
        assert!(found.status.success(), "{found:?}");
        String::from_utf8(found.stdout).unwrap()
    };
    let before = files(world.dir.path());
    let described =
        |args: &[&str]| -> Value { serde_json::from_str(&world.starter(args)).unwrap() };
    let whole = described(&["--json", "describe"]);
    let alone = described(&["--json", "describe", "commands"]);
    let human = world.starter(&["describe", "commands"]);
    assert_eq!(
        files(world.dir.path()),
        before,
        "describe left files behind"
    );

    assert_eq!(whole["commands"], alone["commands"]);
    let commands = alone["commands"].as_array().unwrap();
    let names: Vec<&str> = commands
        .iter()
        .map(|command| command["command"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["where-work-stands", "kept"]);
    let tools = whole["tools"]["list"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool["tool"] == "where_work_stands")
        .unwrap();
    assert_eq!(commands[0]["says"], tool["says"]);
    assert_eq!(commands[0]["nested_commands_listed_by"], Value::Null);
    assert_eq!(
        commands[1]["nested_commands_listed_by"],
        "starter kept --help"
    );
    let nested = world.starter(&["kept", "--help"]);
    assert!(nested.contains("\n  restore "), "{nested}");
    let help = world.starter(&["--help"]);
    for command in commands {
        let (name, says) = (&command["command"], command["says"].as_str().unwrap());
        let name = name.as_str().unwrap();
        assert!(help.contains(&format!("\n  {name} ")), "{help}");
        assert!(human.contains(&format!("\n  {name} ")), "{human}");
        assert!(human.contains(says), "{human}");
    }
}

#[test]
fn the_job_runs_in_the_checkout() {
    let world = World::new();
    std::fs::write(world.repo.join("loose.txt"), "in no commit\n").unwrap();
    let loose = world.git(&["hash-object", "-w", "loose.txt"]);
    let mut session = world.owners_session();
    let started = session.call("start_job", json!({"name": "verify_objects"}));
    let id: u64 = started
        .split("as job ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .unwrap_or_else(|| panic!("{started}"))
        .parse()
        .unwrap();
    let ended = session.call("job", json!({"id": id, "wait_seconds": 60}));
    assert!(
        ended.starts_with(&format!(
            "the job verify_objects (job {id}) succeeded (exit 0)"
        )),
        "{ended}"
    );
    assert!(ended.contains(&format!("dangling blob {loose}")), "{ended}");
}

#[test]
fn the_everyday_pack_refuses_to_stash_what_another_open_session_changed() {
    let world = World::new();
    let theirs = world.repo.join("theirs");
    std::fs::write(&theirs, "first\n").unwrap();
    world.git(&["add", "."]);
    world.git(&[
        "-c",
        "user.name=Synthetic",
        "-c",
        "user.email=synthetic@example.invalid",
        "commit",
        "-q",
        "-m",
        "Add a file",
    ]);
    for session in ["synthetic-session", "another-session"] {
        world.hook(session, "SessionStart", &json!({"source": "startup"}));
    }
    let edits = |response: Option<Value>| {
        let mut call = json!({"tool_name": "Bash", "tool_use_id": "edit", "tool_input": {"command": "make it so"}});
        if let Some(response) = response {
            call["tool_response"] = response;
        }
        call
    };
    world.hook("another-session", "PreToolUse", &edits(None));
    std::fs::write(&theirs, "second\n").unwrap();
    world.hook("another-session", "PostToolUse", &edits(Some(json!({}))));
    let output = world.hook(
        "synthetic-session",
        "PreToolUse",
        &json!({"tool_name": "Bash", "tool_use_id": "stash", "tool_input": {"command": "git stash"}}),
    );
    let said: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny", "{said}");
    let why = said["permissionDecisionReason"].as_str().unwrap();
    assert!(why.contains("theirs of session another-session"), "{why}");
}

#[test]
fn the_everyday_pack_refuses_a_kill_that_would_hit_the_sessions_own_shell() {
    let world = World::new();
    let output = world.hook(
        "synthetic-session",
        "PreToolUse",
        &json!({
            "tool_name": "Bash",
            "tool_input": {"command": "pkill -f synthetic-server-of-the-starter"},
        }),
    );
    let said: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    let said = &said["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny", "{said}");
    let listed = world.starter(&["guards", "list"]);
    assert!(listed.contains("the pack everyday"), "{listed}");
    assert!(
        listed.contains("fired    once in the last 30 days"),
        "{listed}"
    );
}
