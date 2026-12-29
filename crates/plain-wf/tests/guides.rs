#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use rustix::pty::{grantpt, ptsname, unlockpt};
use serde_json::{Value, json};
use test_services::command_in_world;

const GUIDE: &str =
    "+++\ncue = \"About the lamps\"\npaths = [\"lamps/**\"]\n+++\nMind the lamps.\n";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn holding(file: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["guides", "lamps"] {
            std::fs::create_dir_all(world.repo().join(folder)).unwrap();
        }
        let made = world.command("git", &["init", "-q", "-b", "main"]).output();
        assert!(made.unwrap().status.success());
        world.put(".gitignore", ".wf\n");
        world.put("guides/lamps.md", GUIDE);
        world.put("lamps/one", "lit\n");
        world.put("wf.toml", file);
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).unwrap();
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path());
        let of_a_session = ["WF_STATE_DIR", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
    }

    fn wf(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf"), args);
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn accepts(&self) {
        let master = test_services::terminal_master().unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let screen = || {
            let mut options = File::options();
            options.read(true).write(true);
            options.open(name.to_str().unwrap()).unwrap()
        };
        let mut person = File::from(master);
        let mut command = self.command(env!("CARGO_BIN_EXE_wf"), &["trust"]);
        command.env("GIT_ALLOW_PROTOCOL", "file");
        command.stdin(screen()).stdout(screen()).stderr(screen());
        let mut child = command.spawn().unwrap();
        drop(command);
        writeln!(person, "yes").unwrap();
        let mut shown = Vec::new();
        let _fails_once_the_last_screen_closed = person.read_to_end(&mut shown);
        assert!(
            child.wait().unwrap().success(),
            "{}",
            String::from_utf8_lossy(&shown)
        );
    }

    fn hook(&self) -> Command {
        self.command(env!("CARGO_BIN_EXE_wf"), &["hook", "claude-code"])
    }

    fn hears_after_an_edit(&self, session: &str, command: Command) -> String {
        let input = json!({
            "session_id": session,
            "cwd": self.repo(),
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": {"file_path": self.repo().join("lamps/one")},
        });
        Self::hook_answer(command, input)
    }

    fn hook_answer(mut command: Command, input: Value) -> String {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let ran = child.wait_with_output().unwrap();
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn receives_guide(&self, hook: impl Fn() -> Command) {
        let tries = Cell::new(0);
        let heard = RefCell::new(String::new());
        test_services::until("a hook to answer within its half second", || {
            tries.set(tries.get() + 1);
            heard.replace(self.hears_after_an_edit(&format!("session-{}", tries.get()), hook()));
            !heard.borrow().is_empty()
        });
        let heard = heard.into_inner();
        assert!(heard.contains("Mind the lamps."), "{heard}");
    }
}

#[test]
fn harness_anything_points_to_the_guide_help_added_by_plain_wf() {
    let world = World::holding("format = 1\nguides = true\n");
    world.accepts();
    let skill = String::from_utf8(world.wf(&["harness-anything"]).stdout).unwrap();
    let paths: Vec<_> = skill
        .split('`')
        .filter_map(|part| part.strip_prefix("wf guides ")?.strip_suffix(" --help"))
        .collect();
    assert!(
        !paths.is_empty(),
        "show where to find the guide format in Harness Anything"
    );
    for path in paths {
        let mut args = vec!["help", "guides"];
        args.extend(path.split_whitespace());
        let help = world.wf(&args);
        assert!(
            help.status.success(),
            "correct `wf guides {path} --help` in Harness Anything: {help:?}"
        );
    }
}

#[test]
fn a_guide_reaches_a_session_of_plain_wf_where_the_accepted_file_switches_guides_on() {
    let world = World::holding("format = 1\nguides = true\n");
    assert_eq!(world.hears_after_an_edit("held-back", world.hook()), "");
    world.accepts();
    world.receives_guide(|| world.hook());
    let listed = world.wf(&["guides", "list"]);
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(listed.contains("About the lamps"), "{listed}");
}

#[test]
fn plain_wf_gives_no_guide_without_the_line_that_switches_them_on() {
    for file in ["format = 1\n", "format = 1\nguides = false\n"] {
        let world = World::holding(file);
        world.accepts();
        assert_eq!(world.hears_after_an_edit("s1", world.hook()), "");
        let listed = world.wf(&["guides", "list"]);
        assert_eq!(listed.status.code(), Some(2), "{listed:?}");
    }
}

#[test]
fn setup_writes_a_guide_the_library_can_read_and_keeps_the_document_and_table() {
    let world = World::holding("format = 1\nguides = true\n");
    let table = "| Area | Document |\n| --- | --- |\n| `apps/web` | [Rules](docs/page.md#layout) |\n| Lamps | [Light](docs/lights.md) |\n| Mobile layout | [Size](docs/size.md) |\n";
    let page = "# Layout\n\nKeep the margins.\n\n# Icons\n\nUse squares.\n";
    for folder in ["apps/web", "docs", "mobile"] {
        std::fs::create_dir_all(world.repo().join(folder)).unwrap();
    }
    for (file, text) in [
        ("AGENTS.md", table),
        ("apps/web/index", ""),
        ("mobile/main", ""),
        ("docs/page.md", page),
        ("docs/lights.md", "Keep them lit."),
        ("docs/size.md", "Keep it small."),
    ] {
        world.put(file, text);
    }
    assert!(
        world
            .command("git", &["add", "."])
            .status()
            .unwrap()
            .success()
    );
    let setup = |args: &[&str]| {
        let answer = world.wf(&[&["setup"][..], args].concat());
        assert!(answer.status.success(), "{answer:?}");
        String::from_utf8(answer.stdout).unwrap()
    };
    let shown = setup(&[]);
    for expected in [
        "1. guide from AGENTS.md",
        "1 of 10 tracked files",
        "paths = [\"apps/web/**\"]",
        "2. guide from AGENTS.md",
        "paths = [\"lamps/**\"]",
        "docs/size.md: Mobile layout needs a path",
    ] {
        assert!(shown.contains(expected), "missing {expected} in {shown}");
    }
    assert!(!shown.contains("mobile/**"), "{shown}");
    assert_eq!(
        std::fs::read_dir(world.repo().join("guides"))
            .unwrap()
            .count(),
        1
    );
    let wrote = setup(&["--accept", "1"]);
    assert!(wrote.contains("docs/page.md#layout"), "{wrote}");
    let found = guides::in_checkout(&world.repo()).unwrap();
    assert!(found.faults.is_empty(), "{found:?}");
    assert_eq!(found.guides.len(), 2);
    let guide = found
        .guides
        .iter()
        .find(|guide| guide.from.is_some())
        .unwrap();
    assert_eq!(guide.from.as_deref(), Some("docs/page.md#layout"));
    assert_eq!(guide.body, "# Layout\n\nKeep the margins.");
    for (file, before) in [
        ("AGENTS.md", table),
        ("docs/page.md", page),
        ("guides/lamps.md", GUIDE),
    ] {
        assert_eq!(
            std::fs::read_to_string(world.repo().join(file)).unwrap(),
            before
        );
    }
    let again = setup(&["--json"]);
    let again: serde_json::Value = serde_json::from_str(&again).unwrap();
    assert_eq!(again["proposals"], json!([]));
    assert_eq!(again["declined"], 1);
}

impl World {
    fn pins_and_caches_this_wf(&self) {
        let version = env!("CARGO_PKG_VERSION");
        let arch = std::env::consts::ARCH;
        let system = if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-musl"
        };
        let archive = format!("wf-{version}-{arch}-{system}");
        let checksum = "ab".repeat(32);
        self.put("SHA256SUMS", &format!("{checksum}  {archive}.tar.gz\n"));
        let written = self.wf(&["write-launcher", "SHA256SUMS"]);
        assert!(written.status.success(), "{written:?}");
        let cache = self
            .dir
            .path()
            .join("cache/wf")
            .join(format!("{archive}-{checksum}"));
        std::fs::create_dir_all(&cache).unwrap();
        symlink(env!("CARGO_BIN_EXE_wf"), cache.join("wf")).unwrap();
    }

    fn offline_launcher(&self, args: &[&str]) -> Command {
        let mut launcher = self.command("sh", &["wf.sh"]);
        let bin = self.dir.path().join("bin");
        let path = std::env::var_os("PATH").unwrap();
        let path =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
        launcher
            .args(args)
            .env("PATH", path)
            .env_remove("GH_REPO")
            .env("GIT_SSH_COMMAND", "ssh")
            .env_remove("WF_GITHUB_FILE")
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"));
        launcher
    }
}

#[test]
fn the_cached_launcher_serves_checks_jobs_and_guides_offline_and_only_a_github_read_fails() {
    let world = World::holding(
        r#"format = 1
guides = true

[check.lint]
command = "test -f lamps/one"
time = "1m"

[job.sweep]
command = "echo swept"
time = "1m"
"#,
    );
    for args in [
        ["remote", "add", "origin", "git@github.com:o/r.git"].as_slice(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    ] {
        let ran = world.command("git", args).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    world.accepts();
    world.pins_and_caches_this_wf();
    let bin = world.dir.path().join("bin");
    let calls = bin.join("calls");
    for program in [
        "curl", "wget", "gh", "ssh", "scp", "sftp", "rsync", "nc", "ping",
    ] {
        os::write_program(
            bin.join(program),
            r#"#!/bin/sh
echo "${0##*/} $*" >>"${0%/*}/calls"
echo 'network is unreachable' >&2
exit 1
"#,
        )
        .unwrap();
    }

    let hook = || world.offline_launcher(&["hook", "claude-code"]);
    World::hook_answer(
        hook(),
        json!({
            "session_id": "session-1",
            "cwd": world.repo(),
            "hook_event_name": "SessionStart",
            "source": "startup",
        }),
    );
    let mut server = world
        .offline_launcher(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut request = |method: &str, params: Value| {
        let ask = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(input, "{ask}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let mut answer: Value = serde_json::from_str(&line).unwrap();
        answer["result"].take()
    };
    let started = request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
    );
    assert!(started["instructions"].is_string(), "{started}");
    let mut call = |name: &str, arguments: Value, fails: bool| {
        let result = request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(result["isError"], fails, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    };
    let passed = call("run_check", json!({"check": "lint"}), false);
    assert!(passed.contains("the check lint passed"), "{passed}");
    call("start_job", json!({"name": "sweep"}), false);
    let ended = call("job", json!({"name": "sweep"}), false);
    assert!(
        ended.contains("succeeded") && ended.contains("swept"),
        "{ended}"
    );
    world.receives_guide(hook);
    assert!(
        !calls.exists(),
        "a local operation asked the network: {:?}",
        std::fs::read_to_string(&calls)
    );

    let invalid = call(
        "github_read",
        json!({"kind": "issues", "state": "merged"}),
        true,
    );
    assert!(
        invalid.starts_with("an issue is never merged"),
        "keep the original refusal when no GitHub request was made: {invalid}"
    );
    let refused = call("github_read", json!({"kind": "issue", "number": 7}), true);
    assert!(
        refused.contains("GitHub")
            && refused.contains("gh issue view 7")
            && refused.contains("network is unreachable"),
        "{refused}"
    );
    let passed = call(
        "run_check",
        json!({"check": "lint", "restart": true}),
        false,
    );
    assert!(passed.contains("the check lint passed"), "{passed}");
    drop(input);
    assert!(server.wait().unwrap().success());
    let asked = std::fs::read_to_string(calls).unwrap();
    assert!(
        asked.starts_with("gh issue view 7 ") && asked.lines().count() == 1,
        "{asked}"
    );
}
