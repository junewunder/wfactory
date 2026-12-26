#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SCRIPT_TOOLS_ENV: &str = "TOOL_FACTORY_SCRIPT_TOOLS";
const FOLDER: &str = "lookups";
const FIND: &str = "description = \"Find the notes that hold a word\"\ntime = \"30s\"\n\n[input.word]\ntype = \"string\"\ndescription = \"The word\"\n";

struct Repo(tempfile::TempDir);

struct Server {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::create_dir(dir.path().join(FOLDER)).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "a $(b) lamp\na moth\n").unwrap();
        Repo(dir)
    }

    fn tool(&self, name: &str, declared: &str, script: &str) {
        let folder = self.0.path().join(FOLDER);
        std::fs::write(folder.join(format!("{name}.toml")), declared).unwrap();
        let script = format!("#!/bin/sh\n{script}\n");
        os::write_program(folder.join(format!("{name}.sh")), script).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, self.0.path());
        command
            .args(args)
            .current_dir(self.0.path())
            .env(SCRIPT_TOOLS_ENV, FOLDER);
        for unset in [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn server(&self) -> Server {
        let mut child = self
            .command(&["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Server { child, stdout }
    }
}

impl Server {
    fn asks(&mut self, method: &str, params: Value) {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.asks(method, params);
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        reply["result"].take()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} did not happen within 30s");
}

fn child_in(file: &Path) -> Option<String> {
    let pid = std::fs::read_to_string(file).ok()?;
    pid.ends_with('\n').then(|| pid.trim().to_owned())
}

fn runs(pid: &str) -> bool {
    let sent = Command::new("kill").args(["-0", pid]).output().unwrap();
    sent.status.success()
}

#[test]
fn a_script_with_a_declaration_is_listed_and_answers_and_a_broken_one_is_named_at_the_start() {
    let repo = Repo::new();
    repo.tool("find_word", FIND, "grep -F -- \"$INPUT_WORD\" notes.txt");
    repo.tool("mute", "time = \"1s\"\n", ":");
    let alone: PathBuf = [FOLDER, "alone.toml"].iter().collect();
    std::fs::write(repo.0.path().join(&alone), FIND).unwrap();

    let mut server = repo.server();
    let told = server.request("initialize", json!({"protocolVersion": "2025-06-18"}));
    let told = told["instructions"].as_str().unwrap();
    assert!(
        told.contains("lookups/alone.toml: its script is missing"),
        "{told}"
    );
    assert!(
        told.contains("lookups/mute.toml: it has no description"),
        "{told}"
    );

    let listed = server.request("tools/list", json!({}));
    let tools = listed["tools"].as_array().unwrap();
    let find = tools.iter().find(|tool| tool["name"] == "find_word");
    assert_eq!(
        find.unwrap(),
        &json!({
            "name": "find_word",
            "description": "Find the notes that hold a word",
            "inputSchema": {
                "type": "object",
                "properties": {"word": {"type": "string", "description": "The word"}},
                "required": ["word"],
                "additionalProperties": false,
            },
        })
    );
    assert!(tools.iter().any(|tool| tool["name"] == "count_words"));
    assert!(
        tools
            .iter()
            .all(|tool| tool["name"] != "mute" && tool["name"] != "alone")
    );

    let called = server.request(
        "tools/call",
        json!({"name": "find_word", "arguments": {"word": "$(b)"}}),
    );
    assert_eq!(called["content"][0]["text"], "a $(b) lamp\n");
    assert_eq!(called["isError"], false);
    drop(server);

    let logged = repo
        .command(&["--json", "log", "--name", "mcp.script_tool_left_out"])
        .output()
        .unwrap();
    let logged = String::from_utf8(logged.stdout).unwrap();
    assert!(
        logged.contains("lookups/alone.toml") && logged.contains("lookups/mute.toml"),
        "{logged}"
    );
    let described = repo.command(&["describe", "tools"]).output().unwrap();
    let described = String::from_utf8(described.stdout).unwrap();
    assert!(
        described.contains("find_word")
            && described.contains("Left out: lookups/mute.toml: it has no description"),
        "{described}"
    );
}

#[test]
fn two_sessions_that_ask_at_once_run_a_script_once_and_an_uncommitted_edit_runs_it_again() {
    let repo = Repo::new();
    let declared = FIND.replace("\n\n", "\nreads = [\"*.txt\"]\n\n");
    let script = "echo run >> runs; sleep 1; grep -F -- \"$INPUT_WORD\" notes.txt";
    repo.tool("find_word", &declared, script);
    std::fs::write(repo.0.path().join("runs"), "").unwrap();
    for args in [
        &["add", "."][..],
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-qm",
            "first",
        ],
    ] {
        let mut git = Command::new("git");
        let ran = git.args(args).current_dir(repo.0.path()).status().unwrap();
        assert!(ran.success());
    }
    let call = json!({"name": "find_word", "arguments": {"word": "moth"}});
    let mut servers = [repo.server(), repo.server()];
    for server in &mut servers {
        server.request("initialize", json!({}));
    }
    for server in &mut servers {
        server.asks("tools/call", call.clone());
    }
    let mut answers = servers.each_mut().map(|server| {
        let mut line = String::new();
        server.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        text.to_owned()
    });
    answers.sort_by_key(String::len);
    let from_the_cache = |text: &str| {
        let last = text.lines().last().unwrap();
        last.starts_with("wf answered from its cache")
    };
    assert_eq!(answers[0], "a moth\n");
    assert!(
        answers[1].starts_with("a moth\n") && from_the_cache(&answers[1]),
        "{answers:?}"
    );
    let runs = || {
        let runs = std::fs::read_to_string(repo.0.path().join("runs")).unwrap();
        runs.lines().count()
    };
    assert_eq!(runs(), 1);

    std::fs::write(repo.0.path().join("notes.txt"), "a grey moth\n").unwrap();
    let called = servers[0].request("tools/call", call);
    assert_eq!(called["content"][0]["text"], "a grey moth\n");
    assert_eq!(runs(), 2);
}

#[test]
fn a_script_still_running_when_its_session_closes_ends_with_its_child() {
    let repo = Repo::new();
    repo.tool(
        "hangs",
        &FIND.replace("30s", "10m"),
        "sleep 600 & echo $! > child; wait",
    );
    let mut server = repo.server();
    server.request("initialize", json!({}));
    server.asks(
        "tools/call",
        json!({"name": "hangs", "arguments": {"word": "a"}}),
    );
    let written = repo.0.path().join("child");
    wait_for("the script's start", || child_in(&written).is_some());
    let child = child_in(&written).unwrap();
    assert!(runs(&child));
    drop(server.child.stdin.take());
    wait_for("the server's end", || {
        server.child.try_wait().unwrap().is_some()
    });
    wait_for("the child's end", || !runs(&child));
}

const LOOKS_UP: &str = "grep -F -- \"$INPUT_WORD\" notes.txt";
const TAKES_NOTHING: &str = "description = \"Show the notes\"\ntime = \"30s\"\n";

fn example(rest: &str) -> String {
    format!("\n[[example]]\n{rest}\n")
}

impl Repo {
    fn write(&self, path: &str, text: &str) {
        let file = self.0.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn by_a_link(&self) -> (tempfile::TempDir, PathBuf) {
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("code");
        std::os::unix::fs::symlink(self.0.path().parent().unwrap(), &link).unwrap();
        let top = link.join(self.0.path().file_name().unwrap());
        (elsewhere, top)
    }

    fn try_tools(&self, args: &[&str]) -> (Option<i32>, String) {
        let args = [&["try-tools"], args].concat();
        let ran = self.command(&args).output().unwrap();
        let said = [ran.stdout, ran.stderr].concat();
        (ran.status.code(), String::from_utf8(said).unwrap())
    }
}

#[test]
fn an_answer_that_no_longer_holds_what_its_example_says_fails_with_the_start_of_the_answer() {
    let repo = Repo::new();
    let lamp = example("input = { word = \"a\" }\ncontains = \"$(b) lamp\"");
    repo.tool("find_word", &format!("{FIND}{lamp}"), LOOKS_UP);
    let quiet = format!("{TAKES_NOTHING}{}", example("contains = \"moth\""));
    repo.tool("quiet", &quiet, "cat notes.txt");
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(0), "{said}");
    assert!(
        said.contains("passed: find_word example 1 {\"word\":\"a\"}\n")
            && said.contains("passed: quiet example 1 {}\n")
            && said.ends_with("2 passed, 0 failed\n"),
        "{said}"
    );

    repo.write("notes.txt", "a moth\na wasp\n");
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("failed: find_word example 1 {\"word\":\"a\"}: its answer does not contain \"$(b) lamp\", and starts with \"a moth\\na wasp\\n\"\n"),
        "{said}"
    );
    repo.write("notes.txt", "");
    let (code, said) = repo.try_tools(&["quiet"]);
    assert_eq!(code, Some(1), "{said}");
    assert_eq!(
        said,
        "failed: quiet example 1 {}: its answer does not contain \"moth\", and is empty\n0 passed, 1 failed\n"
    );
    let (code, said) = repo.try_tools(&["find_wrod"]);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("no script tool is named \"find_wrod\"; there are: find_word, quiet"),
        "{said}"
    );

    std::fs::remove_file(repo.0.path().join("notes.txt")).unwrap();
    let shown = repo
        .command(&["--json", "try-tools", "find_word"])
        .output()
        .unwrap();
    assert_eq!(shown.status.code(), Some(1));
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["passed"], false);
    let why = shown["examples"][0]["why"].as_str().unwrap();
    assert!(why.contains("find_word failed with exit code 2"), "{why}");
}

#[test]
fn an_input_the_declaration_refuses_fails_its_example_unless_that_expects_a_refusal() {
    let repo = Repo::new();
    let tried = |rest: &str, script: &str| {
        repo.tool("say", &format!("{FIND}{}", example(rest)), script);
        repo.try_tools(&[])
    };
    let runs = "echo hello";
    let unknown = "input = { word = \"a\", wrod = \"a\" }\ncontains = \"hello\"";
    let (code, said) = tried(unknown, runs);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("say was not run: ") && said.contains("there is no input"),
        "{said}"
    );
    let wrong_type = "input = { word = 3 }\nrefused = true";
    let right = "input = { word = \"a\" }\nrefused = true";
    for (rest, script, passes) in [
        (
            format!("{wrong_type}\ncontains = \"takes type string\""),
            runs,
            true,
        ),
        (
            format!("{wrong_type}\ncontains = \"is missing\""),
            runs,
            false,
        ),
        (right.to_owned(), runs, false),
        (
            format!("{right}\ncontains = \"no a\""),
            "echo no a >&2; exit 1",
            true,
        ),
        (right.to_owned(), "kill -9 $$", false),
    ] {
        let (code, said) = tried(&rest, script);
        assert_eq!(code, Some(i32::from(!passes)), "{rest}: {said}");
    }
}

#[test]
fn a_tool_without_an_example_is_named_and_fails_only_when_asked_and_a_broken_one_always_fails() {
    let repo = Repo::new();
    repo.tool("find_word", FIND, LOOKS_UP);
    for (args, exits) in [(&[][..], 0), (&["--require-examples"], 1)] {
        let (code, said) = repo.try_tools(args);
        assert_eq!(code, Some(exits), "{said}");
        assert!(said.contains("without an example: find_word\n"), "{said}");
    }
    repo.tool("mute", "time = \"1s\"\n", ":");
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("cannot be used: lookups/mute.toml: it has no description"),
        "{said}"
    );
    assert_eq!(repo.try_tools(&["find_word"]).0, Some(0));
}

#[test]
fn an_example_in_a_fixture_folder_sees_no_file_that_only_the_checkout_has() {
    let repo = Repo::new();
    let fixture = "lookups/fixtures/lamps";
    let rest =
        format!("input = {{ word = \"lamp\" }}\ncontains = \"lamp\"\nfolder = \"{fixture}\"");
    let declared = format!("{FIND}{}", example(&rest));
    repo.write(&format!("{fixture}/other.txt"), "nothing\n");
    let added = Command::new("git")
        .args(["add", "notes.txt"])
        .current_dir(repo.0.path())
        .status();
    assert!(added.unwrap().success());
    let found_in_the_fixture = [
        LOOKS_UP,
        "cat \"$(dirname \"$0\")/../notes.txt\"",
        "cat \"$(git rev-parse --show-toplevel)/notes.txt\"",
        "git show :notes.txt",
    ];
    let never_found = [
        "cat ../../../notes.txt",
        "cat \"$TOP/notes.txt\"",
        "cat \"$TOP_BY_A_LINK/notes.txt\"",
        "cat \"${NOTES_OPTION#--notes=}\"",
    ];
    let (_elsewhere, by_a_link) = repo.by_a_link();
    let mut option = OsString::from("--notes=");
    option.push(by_a_link.join("notes.txt"));
    let tried = |script: &str| {
        repo.tool("find_word", &declared, script);
        let ran = repo
            .command(&["try-tools"])
            .env("TOP", repo.0.path())
            .env("TOP_BY_A_LINK", &by_a_link)
            .env("NOTES_OPTION", &option)
            .env("GIT_DIR", repo.0.path().join(".git"))
            .env("GIT_WORK_TREE", repo.0.path())
            .output()
            .unwrap();
        (ran.status.code(), String::from_utf8(ran.stdout).unwrap())
    };
    for script in found_in_the_fixture.iter().chain(&never_found) {
        let (code, said) = tried(script);
        assert_eq!(code, Some(1), "{script}: {said}");
        assert!(
            said.contains("find_word failed with exit code"),
            "{script}: {said}"
        );
    }
    let notes = format!("{fixture}/notes.txt");
    repo.write(&notes, "a lamp\n");
    for script in found_in_the_fixture {
        let (code, said) = tried(script);
        assert_eq!(code, Some(0), "{script}: {said}");
    }

    let link = repo.0.path().join(&notes);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(repo.0.path().join("notes.txt"), link).unwrap();
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("is a link to an absolute path"), "{said}");
    repo.tool("find_word", &declared.replace(fixture, "."), LOOKS_UP);
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("holds the whole checkout"), "{said}");
}

#[test]
fn an_example_in_a_fixture_folder_finds_no_program_that_only_the_checkout_has_on_path() {
    let repo = Repo::new();
    let rest = "input = { word = \"lamp\" }\ncontains = \"a lamp\"\nfolder = \"lamps\"";
    repo.write("lamps/other.txt", "nothing\n");
    repo.tool(
        "find_word",
        &format!("{FIND}{}", example(rest)),
        "find-notes",
    );
    let helper = "#!/bin/sh\necho a lamp\n";
    let in_the_checkout = repo.0.path().join("bin");
    std::fs::create_dir(&in_the_checkout).unwrap();
    os::write_program(in_the_checkout.join("find-notes"), helper).unwrap();
    let (_elsewhere, by_a_link) = repo.by_a_link();
    let outside = tempfile::tempdir().unwrap();
    let tried = || {
        let mut command = repo.command(&["try-tools"]);
        let machine = std::env::var_os("PATH").unwrap();
        let folders = [
            in_the_checkout.clone(),
            by_a_link.join("bin"),
            outside.path().to_path_buf(),
        ];
        let path = folders.into_iter().chain(std::env::split_paths(&machine));
        command.env("PATH", std::env::join_paths(path).unwrap());
        let ran = command.output().unwrap();
        (ran.status.code(), String::from_utf8(ran.stdout).unwrap())
    };
    let (code, said) = tried();
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.contains("find_word failed with exit code 127"),
        "{said}"
    );
    os::write_program(outside.path().join("find-notes"), helper).unwrap();
    let (code, said) = tried();
    assert_eq!(code, Some(0), "{said}");
}

#[test]
fn an_example_that_hangs_ends_at_its_tools_limit_and_the_others_end_before_it() {
    let repo = Repo::new();
    let word = example("input = { word = \"a\" }\ncontains = \"moth\"");
    let hangs = format!("{}{word}", FIND.replace("30s", "3s"));
    repo.tool("a_hang", &hangs, "sleep 600");
    repo.tool("find_word", &format!("{FIND}{word}"), LOOKS_UP);
    let (code, said) = repo.try_tools(&[]);
    assert_eq!(code, Some(1), "{said}");
    let lines: Vec<&str> = said.lines().collect();
    assert!(
        lines[0].starts_with("passed: find_word example 1"),
        "{said}"
    );
    assert!(
        lines[1].starts_with("failed: a_hang example 1")
            && lines[1].contains("did not end within its time limit of 3s"),
        "{said}"
    );
}

#[test]
fn an_interrupted_trial_ends_the_scripts_and_what_they_started() {
    let repo = Repo::new();
    let word = example("input = { word = \"a\" }\ncontains = \"moth\"");
    let hangs = format!("{}{word}", FIND.replace("30s", "10m"));
    repo.tool("hangs", &hangs, "sleep 600 & echo $! > child; wait");
    let mut trial = repo
        .command(&["try-tools"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let written = repo.0.path().join("child");
    wait_for("the script's start", || child_in(&written).is_some());
    let asked = Command::new("kill").arg(trial.id().to_string()).status();
    assert!(asked.unwrap().success());
    assert_eq!(trial.wait().unwrap().code(), Some(128 + 15));
    let child = child_in(&written).unwrap();
    wait_for("the child's end", || !runs(&child));
}
