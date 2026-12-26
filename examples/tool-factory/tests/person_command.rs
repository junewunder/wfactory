#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::{Value, json};
use test_services::{command_in_world, until};

#[cfg(target_os = "linux")]
const KEPT_FROM_CHILDREN: OpenptFlags = OpenptFlags::CLOEXEC;
#[cfg(not(target_os = "linux"))]
const KEPT_FROM_CHILDREN: OpenptFlags = OpenptFlags::empty();
#[cfg(target_os = "linux")]
const IN_THE_TERMINAL: &[&str] = &["setsid", "--ctty", "--wait"];
#[cfg(not(target_os = "linux"))]
const IN_THE_TERMINAL: &[&str] = &[
    "perl",
    "-MPOSIX",
    "-e",
    "my $tiocsctty = 0x20007461; POSIX::setsid() > 0 && ioctl(STDIN, $tiocsctty, 0) && exec(@ARGV); die $!",
];
const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SET_BY_SESSIONS: &[&str] = &[
    "WF_STATE_DIR",
    "WF_UNIT",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_REVIEW",
    "T3CODE_THREAD_ID",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
    "CODEX_THREAD_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "OPENCODE",
    "AI_AGENT",
];
const LOOKS_EVERY: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
const TYPED: &str = "synthetic-typed-0451";
const PRINTED: &str = "synthetic-printed-1540";
const ASKS_FOR_A_LINE: &str = "echo ran >> runs; printf 'Password: '; read -r typed; echo \"$typed\" | tr 0451 1540 | sed s/typed/printed/; exit 3";

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(checkout.root()).unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(checkout.root())
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("the repo")
    }

    fn command(&self, program: &str) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        for name in SET_BY_SESSIONS {
            command.env_remove(name);
        }
        command.current_dir(self.root());
        command
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.root().join("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn session(&self) -> Session {
        self.session_of(&mut self.command(FACTORY))
    }

    fn session_of(&self, factory: &mut Command) -> Session {
        let mut child = factory
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Session {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            answers: String::new(),
        }
    }

    fn without_a_terminal(&self, line: &str, set: &[(&str, &str)]) -> Output {
        self.command("sh")
            .args(["-c", line])
            .envs(set.iter().copied())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn terminal(&self, line: &str) -> Terminal {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | KEPT_FROM_CHILDREN).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let screen = || {
            File::options()
                .read(true)
                .write(true)
                .open(name.to_str().unwrap())
                .unwrap()
        };
        let child = self
            .command(IN_THE_TERMINAL[0])
            .args(&IN_THE_TERMINAL[1..])
            .args(["sh", "-c", line])
            .stdin(screen())
            .stdout(screen())
            .stderr(screen())
            .spawn()
            .unwrap();
        let shown = Arc::new(Mutex::new(String::new()));
        let person = File::from(master);
        let mut reads = person.try_clone().unwrap();
        let on_screen = shown.clone();
        let closing = Arc::new(AtomicBool::new(false));
        let is_closing = closing.clone();
        let reader = std::thread::spawn(move || {
            let mut chunk = [0; 1024];
            while !is_closing.load(Ordering::Relaxed) {
                let ready = poll(
                    &mut [PollFd::new(&reads, PollFlags::IN)],
                    Some(&LOOKS_EVERY),
                );
                if ready.unwrap() == 0 {
                    continue;
                }
                let Ok(read @ 1..) = reads.read(&mut chunk) else {
                    return;
                };
                on_screen
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&chunk[..read]));
            }
        });
        Terminal {
            child: RefCell::new(child),
            person,
            shown,
            closing,
            reader,
        }
    }

    fn holds(&self, dir: &Path, word: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(self.holds(&path, word));
            } else if path.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                if bytes
                    .windows(word.len())
                    .any(|window| window == word.as_bytes())
                {
                    found.push(path);
                }
            }
        }
        found
    }
}

struct Terminal {
    child: RefCell<Child>,
    person: File,
    shown: Arc<Mutex<String>>,
    closing: Arc<AtomicBool>,
    reader: JoinHandle<()>,
}

impl Terminal {
    fn shows(&self, words: &str) {
        until(&format!("the terminal to show {words:?}"), || {
            self.shown.lock().unwrap().contains(words)
        });
    }

    fn types(&mut self, line: &str) {
        writeln!(self.person, "{line}").unwrap();
    }

    fn has_ended(&self) -> Option<i32> {
        let status = || self.child.borrow_mut().try_wait().unwrap();
        until("what runs in the terminal to end", || status().is_some());
        status().unwrap().code()
    }

    fn ends(self) -> (Option<i32>, String) {
        let code = self.has_ended();
        self.reader.join().unwrap();
        (code, self.shown.lock().unwrap().clone())
    }

    fn closes(self) {
        self.closing.store(true, Ordering::Relaxed);
        self.reader.join().unwrap();
        drop(self.person);
        let ended = || self.child.borrow_mut().try_wait().unwrap().is_some();
        until("what ran in the closed terminal to end", ended);
    }
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    answers: String,
}

impl Session {
    fn call(&mut self, arguments: Value) -> (bool, String) {
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "run_by_person", "arguments": arguments}});
        writeln!(self.stdin, "{call}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        self.answers.push_str(&line);
        let reply: Value = serde_json::from_str(&line).unwrap();
        let result = &reply["result"];
        (
            result["isError"]
                .as_bool()
                .unwrap_or_else(|| panic!("{reply}")),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn asks(&mut self, command: &str) -> String {
        let (refused, text) = self
            .call(json!({"command": command, "reason": "It signs in to the synthetic service"}));
        assert!(!refused, "{text}");
        text.lines()
            .find(|line| line.starts_with("cd "))
            .unwrap_or_else(|| panic!("{text}"))
            .to_owned()
    }

    fn hears(&mut self, request: i64) -> String {
        let (refused, text) = self.call(json!({"request": request, "wait_seconds": 60}));
        assert!(!refused, "{text}");
        text
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_command_that_reads_a_line_from_the_persons_terminal_is_heard_as_exit_3_and_nothing_else_is_kept()
 {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks(ASKS_FOR_A_LINE);
    let mut terminal = checkout.terminal(&line);
    terminal.shows("Type yes or no:");
    let asked = terminal.shown.lock().unwrap().clone();
    for shown in [
        "It signs in to the synthetic service",
        checkout.root().to_str().unwrap(),
        ASKS_FOR_A_LINE,
    ] {
        assert!(asked.contains(shown), "{shown}\n{asked}");
    }
    assert_eq!(checkout.runs(), 0, "it waits for the yes");
    terminal.types("yes");
    terminal.shows("Password: ");
    terminal.types(TYPED);
    let heard = session.hears(1);
    assert!(heard.contains("exited with code 3 after "), "{heard}");
    let (code, shown) = terminal.ends();
    assert_eq!(code, Some(3), "{shown}");
    assert!(shown.contains(PRINTED), "{shown}");

    let state = checkout.root().join(".wf");
    assert!(
        !checkout.holds(&state, "synthetic service").is_empty(),
        "the search finds what is kept"
    );
    for word in [TYPED, PRINTED] {
        assert_eq!(checkout.holds(&state, word), Vec::<PathBuf>::new());
        assert!(!session.answers.contains(word), "{}", session.answers);
    }

    let (code, shown) = checkout.terminal(&line).ends();
    assert_eq!(code, Some(1), "{shown}");
    assert!(shown.contains("a request runs at most once"), "{shown}");
    assert_eq!(checkout.runs(), 1);
}

#[test]
fn two_terminals_that_both_get_a_yes_run_the_command_once() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks("echo ran >> runs");
    let mut both = [checkout.terminal(&line), checkout.terminal(&line)];
    for terminal in &both {
        terminal.shows("Type yes or no:");
    }
    for terminal in &mut both {
        terminal.types("yes");
    }
    let mut codes = both.map(|terminal| terminal.ends().0);
    codes.sort();
    assert_eq!(codes, [Some(0), Some(1)]);
    assert_eq!(checkout.runs(), 1);
    assert!(session.hears(1).contains("exited with code 0"));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc whether the command still runs"
)]
fn a_terminal_closed_in_the_middle_is_heard_as_an_end_without_a_result() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks("echo ran >> runs; read -r typed");
    let mut terminal = checkout.terminal(&line);
    terminal.shows("Type yes or no:");
    terminal.types("yes");
    until("the command to run", || checkout.runs() == 1);
    let (_, running) = session.call(json!({"request": 1, "wait_seconds": 0}));
    assert!(
        running.contains("has run in their terminal since"),
        "{running}"
    );
    let (refused, late) = session.call(json!({"request": 1, "withdraw": true}));
    assert!(refused && late.contains("a person said yes"), "{late}");

    terminal.closes();
    let heard = session.hears(1);
    assert!(heard.contains("ended without a result"), "{heard}");
    assert!(!heard.contains("exited with code"), "{heard}");
}

#[test]
fn a_command_that_exits_since_its_terminal_closed_has_no_result_where_wf_outlives_the_hang_up() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks("echo ran >> runs; read -r typed");
    let mut terminal = checkout.terminal(&format!("trap '' HUP; {line}"));
    terminal.shows("Type yes or no:");
    terminal.types("yes");
    until("the command to run", || checkout.runs() == 1);
    terminal.closes();
    let heard = session.hears(1);
    assert!(
        heard.contains("ended without a result: its terminal was closed"),
        "{heard}"
    );
    assert!(!heard.contains("exited with code"), "{heard}");
}

#[test]
fn the_line_works_for_a_server_started_in_a_subfolder_with_a_relative_program_and_state_directory()
{
    let checkout = Checkout::new();
    let below = checkout.root().join("below");
    std::fs::create_dir(&below).unwrap();
    std::os::unix::fs::symlink(FACTORY, below.join("factory")).unwrap();
    let mut session = checkout.session_of(
        checkout
            .command("./factory")
            .current_dir(&below)
            .env("WF_STATE_DIR", "state"),
    );
    let line = session.asks("echo ran >> runs");
    let mut terminal = checkout.terminal(&line);
    terminal.shows("Type yes or no:");
    terminal.types("yes");
    let (code, shown) = terminal.ends();
    assert_eq!(code, Some(0), "{shown}");
    assert_eq!(checkout.runs(), 1);
    let heard = session.hears(1);
    assert!(heard.contains("exited with code 0"), "{heard}");
    assert!(!checkout.root().join("state").exists());
}

#[test]
fn a_no_reaches_the_session_and_a_request_taken_back_does_not_run() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks("echo ran >> runs");
    assert_eq!(
        session.asks("echo ran >> runs"),
        line,
        "asked twice is one request"
    );
    let mut terminal = checkout.terminal(&line);
    terminal.shows("Type yes or no:");
    terminal.types("maybe");
    until("the question again", || {
        let shown = terminal.shown.lock().unwrap();
        shown.matches("Type yes or no:").count() == 2
    });
    terminal.types("no");
    let heard = session.hears(1);
    assert!(heard.contains("the person said no"), "{heard}");
    terminal.ends();

    let line = session.asks("echo ran >> runs");
    let mut terminal = checkout.terminal(&line);
    terminal.shows("Type yes or no:");
    let (refused, withdrawn) = session.call(json!({"request": 2, "withdraw": true}));
    assert!(!refused && withdrawn.contains("withdrew it"), "{withdrawn}");
    terminal.types("yes");
    let (code, shown) = terminal.ends();
    assert_eq!(code, Some(1), "{shown}");
    assert_eq!(checkout.runs(), 0);
}

#[test]
fn an_agents_shell_and_a_place_without_a_terminal_run_nothing_and_leave_the_request_open() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    let line = session.asks("echo ran >> runs");
    for (set, why) in [
        (&[("CLAUDECODE", "1")][..], "CLAUDECODE is set here"),
        (&[][..], "is for a person in a terminal"),
    ] {
        let ran = checkout.without_a_terminal(&line, set);
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        let said = String::from_utf8_lossy(&ran.stderr).into_owned();
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(checkout.runs(), 0);
    let (_, text) = session.call(json!({"request": 1, "wait_seconds": 0}));
    assert!(text.contains("waits for a person's yes or no"), "{text}");
}

#[test]
fn what_a_terminal_would_hide_from_the_person_is_refused() {
    let checkout = Checkout::new();
    let mut session = checkout.session();
    for command in [
        "true\nrm notes",
        "rm notes\u{1b}[2K\rtrue",
        "true \u{202e}seton mr",
        " ",
    ] {
        let (refused, text) = session.call(json!({"command": command, "reason": "It signs in"}));
        assert!(refused, "{command:?}: {text}");
    }
    let (refused, text) =
        session.call(json!({"command": "true", "reason": "why", "password": "x"}));
    assert!(refused && text.contains("unknown field"), "{text}");
}
