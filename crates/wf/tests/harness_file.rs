#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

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

    fn write(&self, file: &str) {
        std::fs::write(self.root.join("wf.toml"), file).unwrap();
    }

    fn command_in(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wf"), self.dir.path());
        command.args(args).current_dir(folder);
        for name in [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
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
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        mcp.request(
            "initialize",
            &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        mcp
    }
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn request(&mut self, method: &str, params: &Value) -> Value {
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.stdin, "{asked}").unwrap();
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
    let checkout = Checkout::holding(CHECKS_AND_JOBS);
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

#[test]
fn a_session_that_lost_the_id_of_its_job_finds_it_and_stops_it_with_its_children() {
    let checkout = Checkout::holding(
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
    let child = checkout.root.join("child");
    let written = || std::fs::read_to_string(&child).unwrap_or_default();
    test_services::until("the job to name its child", || written().ends_with('\n'));
    let child = written().trim().to_owned();
    let runs = || {
        let looked = Command::new("ps")
            .args(["-o", "stat=", "-p", &child])
            .output();
        let looked = String::from_utf8(looked.unwrap().stdout).unwrap();
        !looked.trim().is_empty() && !looked.starts_with('Z')
    };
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
    let checkout = Checkout::holding(CHECKS_AND_JOBS);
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
        let checkout = Checkout::holding(&format!("format = 1\ntools = \"lookups\"\n{tools}"));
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
