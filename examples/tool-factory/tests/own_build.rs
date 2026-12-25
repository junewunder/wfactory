#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{command_in_world, until};

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const BUILDS_ITSELF_ENV: &str = "TOOL_FACTORY_BUILDS_ITSELF";
const RELEASE: &str = "target/release/tool-factory";
const MANIFEST: &str = "examples/tool-factory/Cargo.toml";
const CODE: &str = "code.rs";

const CARGO: &str = r#"#!/bin/sh
while [ $# -gt 0 ]; do
  [ "$1" = --target-dir ] && target=$2
  shift
done
cat code.rs >>"$WORLD/built"
grep -q broken code.rs && { echo 'error: the code is broken'; exit 101; }
mkdir -p "$target/release"
rm -f "$target/release/tool-factory"
if grep -q script: code.rs; then
  { echo '#!/bin/sh'; sed -n 's/^script://p' code.rs; } >"$target/release/tool-factory"
else
  { cat "$FACTORY"; cat code.rs; } >"$target/release/tool-factory"
fi
chmod 755 "$target/release/tool-factory"
"#;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.main().join("examples/tool-factory")).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        std::fs::write(world.main().join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(world.main().join(MANIFEST), "").unwrap();
        std::fs::write(world.main().join("notes.txt"), "one two\nthree\n").unwrap();
        world.commits("first");
        let stand_in = CARGO
            .replace("$WORLD", &world.dir.path().to_string_lossy())
            .replace("$FACTORY", FACTORY);
        os::write_program(world.dir.path().join("bin/cargo"), stand_in).unwrap();
        world
    }

    fn main(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn release(&self) -> PathBuf {
        self.main().join(RELEASE)
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.main())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn writes(&self, code: &str) {
        std::fs::write(self.main().join(CODE), format!("{code}\n")).unwrap();
    }

    fn commits(&self, code: &str) -> String {
        self.writes(code);
        self.git(&["add", "Cargo.toml", MANIFEST, "notes.txt", CODE]);
        self.git(&["commit", "-q", "-m", "a change"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn has_an_old_build(&self) -> Vec<u8> {
        self.has_a_build_in(&self.main(), "an old build")
    }

    fn has_a_build_in(&self, checkout: &Path, which: &str) -> Vec<u8> {
        let mut old = std::fs::read(FACTORY).unwrap();
        old.extend(which.as_bytes());
        let release = checkout.join(RELEASE);
        os::write_program(&release, &old).unwrap();
        std::fs::File::open(&release)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        old
    }

    fn command(&self, program: &Path, checkout: &Path, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(program, self.dir.path());
        command
            .args(args)
            .current_dir(checkout)
            .env(
                "PATH",
                format!("{}:{path}", self.dir.path().join("bin").display()),
            )
            .env(BUILDS_ITSELF_ENV, "1")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID");
        command
    }

    fn factory(&self, args: &[&str]) -> Output {
        self.command(Path::new(FACTORY), &self.main(), args)
            .output()
            .unwrap()
    }

    fn opens_a_session(&self) -> Session {
        Session::of(self.command(&self.release(), &self.main(), &["mcp"]))
    }

    fn built(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("built"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn own_build(&self) -> Value {
        std::fs::read(self.main().join(".wf/own-build/record.json"))
            .map(|text| serde_json::from_slice(&text).unwrap())
            .unwrap_or_default()
    }

    fn until_its_build_is(&self, state: &str, commit: &str) {
        until(&format!("the build of {commit} is {state}"), || {
            let record = self.own_build();
            record["state"] == state && record["attempt"]["commit"] == commit
        });
    }

    fn status(&self) -> String {
        let shown = self.factory(&["status"]);
        assert!(shown.status.success(), "{shown:?}");
        String::from_utf8(shown.stdout).unwrap()
    }

    fn log(&self, event: &str) -> String {
        let found = self.factory(&["log", "--name", event]);
        assert!(found.status.success(), "{found:?}");
        String::from_utf8(found.stdout).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let listed = self.factory(&["--json", "job", "list"]);
        let jobs: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        for job in jobs {
            let id = job["id"].to_string();
            self.factory(&["job", "stop", &id]);
            self.factory(&["job", "wait", &id, "--timeout", "15s"]);
        }
        self.factory(&["job", "sweep"]);
    }
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    asked: i64,
    instructions: String,
}

impl Session {
    fn of(mut command: Command) -> Session {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut session = Session {
            child,
            stdin,
            stdout,
            asked: 0,
            instructions: String::new(),
        };
        session.asks("initialize", json!({"protocolVersion": "2025-06-18"}));
        let hello = session.hears();
        session.instructions = hello["result"]["instructions"].as_str().unwrap().to_owned();
        session
    }

    fn asks(&mut self, method: &str, params: Value) {
        self.asked += 1;
        let request =
            json!({"jsonrpc": "2.0", "id": self.asked, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn hears(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn calls(&mut self, tool: &str, arguments: Value) {
        self.asks("tools/call", json!({"name": tool, "arguments": arguments}));
    }

    fn hears_the_answer(&mut self) -> String {
        let reply = self.hears();
        assert_eq!(reply["id"], self.asked, "{reply}");
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn counts_words(&mut self) {
        self.calls("count_words", json!({"path": "notes.txt"}));
    }

    fn answers_from_the_same_server(&mut self) {
        self.counts_words();
        assert!(self.hears_the_answer().starts_with("notes.txt has 3 words"));
    }

    fn answers_from_a_newer_server(&mut self) {
        self.counts_words();
        assert_eq!(
            self.hears()["method"],
            "notifications/tools/list_changed",
            "the call moves the session to the newer build, which says so before it answers"
        );
        assert!(self.hears_the_answer().starts_with("notes.txt has 3 words"));
    }

    fn runs(&self) -> Vec<u8> {
        std::fs::read(format!("/proc/{}/exe", self.child.id())).unwrap()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn five_servers_on_old_code_cause_one_build_and_each_moves_at_a_call_once_no_check_waits() {
    let world = World::new();
    let old = world.has_an_old_build();
    let commit = world.commits("second");
    let worktree = world.dir.path().join("worktree");
    world.git(&["worktree", "add", "-q", worktree.to_str().unwrap()]);
    let own = world.has_a_build_in(&worktree, "the worktree's build");
    let mut sessions: Vec<Session> = (0..5).map(|_| world.opens_a_session()).collect();
    assert!(
        sessions[0]
            .instructions
            .contains("This factory builds the code committed here by itself"),
        "{}",
        sessions[0].instructions
    );
    let check = |wait: u64| json!({"check": "waits_for_go", "wait_seconds": wait});
    let mut checking = sessions.pop().unwrap();
    checking.calls("run_check", check(0));
    let first = checking.hears_the_answer();
    assert!(first.contains("waits_for_go is still running"), "{first}");
    world.until_its_build_is("in_place", &commit);

    let new = std::fs::read(world.release()).unwrap();
    assert!(new.ends_with(b"second\n"), "the committed code is built");
    for session in &mut sessions {
        assert!(session.runs() == old, "a server moves only at a call");
        session.answers_from_a_newer_server();
        assert!(session.runs() == new);
        session.answers_from_the_same_server();
    }

    checking.answers_from_the_same_server();
    std::fs::write(world.main().join("go"), "").unwrap();
    checking.calls("run_check", check(60));
    let verdict = checking.hears_the_answer();
    assert!(verdict.contains("passed"), "{verdict}");
    assert!(checking.runs() == old, "a waiting check holds the move off");
    checking.answers_from_a_newer_server();

    let command = world.command(&worktree.join(RELEASE), &worktree, &["mcp"]);
    let mut in_the_worktree = Session::of(command);
    in_the_worktree.answers_from_the_same_server();
    assert!(in_the_worktree.runs() == own);

    assert_eq!(world.built(), ["second"]);
    let job = world.own_build()["attempt"]["job"].to_string();
    let shown = world.factory(&["--json", "job", "show", &job]);
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    let spec = [&shown["spec"], &shown["job"]["spec"]]
        .into_iter()
        .find(|spec| !spec.is_null())
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(spec["memory_needed"], 1 << 20);
    assert_eq!(
        spec["cpu_weight"], 20,
        "it leaves the processor to other jobs"
    );
}

#[test]
fn edits_put_the_build_off_and_one_that_fails_or_cannot_open_the_state_leaves_the_old_in_place() {
    let world = World::new();
    let old = world.has_an_old_build();
    world.writes("half written");
    let mut session = world.opens_a_session();
    until("the log says why the build is put off", || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        world
            .log("own_build.put_off")
            .contains("uncommitted edits, such as code.rs")
    });
    session.answers_from_the_same_server();
    assert_eq!(world.built(), [""; 0]);

    let broken = world.commits("broken");
    world.until_its_build_is("failed", &broken);
    let output = world.own_build()["attempt"]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        std::fs::read_to_string(&output)
            .unwrap()
            .contains("error: the code is broken")
    );
    let status = world.status();
    assert!(
        status.contains(&format!(
            "the factory's build of its own code at {}",
            &broken[..12]
        )) && status.contains(&output)
            && status.contains("exit status: 101"),
        "{status}"
    );

    let refused = world.commits("script:echo 'cannot open the state' >&2; exit 1");
    let _starts_on_the_mended_code = world.opens_a_session();
    world.until_its_build_is("failed", &refused);
    let status = world.status();
    assert!(
        status.contains("it was built, and cannot serve this state: cannot open the state"),
        "{status}"
    );
    session.answers_from_the_same_server();
    assert!(session.runs() == old);
    assert!(std::fs::read(world.release()).unwrap() == old);
    let beside = std::fs::read_dir(world.release().parent().unwrap()).unwrap();
    assert_eq!(beside.count(), 1, "the refused build is removed");
}

#[test]
fn a_build_that_no_longer_starts_when_a_server_would_move_leaves_the_server_answering() {
    let world = World::new();
    let old = world.has_an_old_build();
    let gone = world.dir.path().join("gone");
    let commit = world.commits(&format!(
        "script:[ ! -e '{}' ] || exit 1; exec '{FACTORY}' \"$@\"",
        gone.display()
    ));
    let mut session = world.opens_a_session();
    world.until_its_build_is("in_place", &commit);
    std::fs::write(&gone, "").unwrap();
    session.answers_from_the_same_server();
    session.answers_from_the_same_server();
    assert!(session.runs() == old);
}

#[test]
fn a_factory_that_does_not_ask_for_it_builds_nothing() {
    let world = World::new();
    let old = world.has_an_old_build();
    world.commits("second");
    let mut command = world.command(&world.release(), &world.main(), &["mcp"]);
    command.env_remove(BUILDS_ITSELF_ENV);
    let mut session = Session::of(command);
    session.answers_from_the_same_server();
    assert!(session.runs() == old);
    assert!(!world.main().join(".wf/own-build").exists());
}
