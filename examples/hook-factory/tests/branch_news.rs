#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::{StandIn, command_in_world, until};

const SESSION: &str = "0c1d-one";
const NOTES_WHAT_IT_IS_ASKED: &str =
    "#!/bin/sh\nfor word in \"$@\"; do printf '%s\\0' \"$word\"; done > \"$ASKED_FOR\"\n";
const HANGS: &str = "#!/bin/sh\necho reached >> \"$(dirname \"$0\")/reached\"\nexec sleep 600\n";
const ASKS_FOR_A_PASSWORD: &str =
    "#!/bin/sh\necho asked >> \"$(dirname \"$0\")/prompted\"\necho secret\n";

struct World {
    dir: tempfile::TempDir,
    stand_in: StandIn,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let stand_in = StandIn::install(dir.path().join("services")).unwrap();
        let world = World { dir, stand_in };
        std::fs::create_dir(world.at("bin")).unwrap();
        os::write_program(world.at("bin/systemd-run"), NOTES_WHAT_IT_IS_ASKED).unwrap();
        world.git("", &["init", "-q", "-b", "main", "seed"]);
        world.commits("seed", &["a.txt", "b.txt"], "Begin");
        world.git("", &["clone", "-q", "--bare", "seed", "origin.git"]);
        world.git("seed", &["remote", "add", "origin", "../origin.git"]);
        world.git("", &["clone", "-q", "origin.git", "repo"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn git(&self, folder: &str, args: &[&str]) -> String {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.at(folder))
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, folder: &str, files: &[&str], subject: &str) {
        for file in files {
            std::fs::write(self.at(folder).join(file), subject).unwrap();
        }
        self.git(folder, &["add", "--all"]);
        self.git(folder, &["commit", "-q", "-m", subject]);
    }

    fn origin_gets(&self, file: &str, subject: &str) -> String {
        self.commits("seed", &[file], subject);
        self.git("seed", &["push", "-q", "origin", "main"]);
        self.git("seed", &["rev-parse", "--short", "HEAD"])
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let path = format!(
            "{}:{}:{path}",
            self.at("bin").display(),
            self.stand_in.dir().display()
        );
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("WF_STATE_DIR", self.at("state"))
            .env("PATH", path)
            .env("ASKED_FOR", self.at("asked-for"))
            .env(test_services::RUNTIME_DIR_ENV, self.stand_in.runtime_dir())
            .env("HOOK_FETCHES", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("HOOK_HANDLERS")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hears(&self, mut hook: Command, event: &str, more: &Value) -> Option<String> {
        let mut input = json!({
            "session_id": SESSION,
            "cwd": self.at("repo"),
            "hook_event_name": event,
            "source": "startup",
            "prompt": "go on",
            "tool_name": "Read",
        });
        let more = more.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(more);
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return None;
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer.get("systemMessage"), None, "{answer}");
        let told = &answer["hookSpecificOutput"]["additionalContext"];
        Some(told.as_str().unwrap().to_owned())
    }

    fn hook(&self, event: &str, more: &Value) -> Option<String> {
        self.hears(self.command(&["hook", "claude-code"]), event, more)
    }

    fn starts(&self) -> String {
        self.hook("SessionStart", &json!({})).unwrap()
    }

    fn calls_a_tool(&self) -> Option<String> {
        self.hook("PostToolUse", &json!({}))
    }

    fn takes_what_was_asked(&self) -> Option<Vec<String>> {
        let asked = std::fs::read_to_string(self.at("asked-for")).ok()?;
        std::fs::remove_file(self.at("asked-for")).unwrap();
        Some(asked.split_terminator('\0').map(str::to_owned).collect())
    }

    fn service_starts(&self, asked: &[String]) {
        let started = command_in_world(self.stand_in.systemd_run(), self.dir.path())
            .args(asked)
            .env(test_services::RUNTIME_DIR_ENV, self.stand_in.runtime_dir())
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    }

    fn logged(&self, name: &str) -> i64 {
        let log = self.at("state/log.db");
        if !log.exists() {
            return 0;
        }
        rusqlite::Connection::open(log)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM event WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    fn fetch_ends_as(&self, event: &str) {
        let before = self.logged(event);
        let asked = self.takes_what_was_asked().expect("a fetch is asked for");
        self.service_starts(&asked);
        until("the background fetch ends", || self.logged(event) > before);
    }

    fn an_hour_passes(&self) {
        let asked = self.at("repo/.git/wf-fetch/origin%2fmain/asked.json");
        assert!(asked.exists());
        std::fs::write(asked, json!({"at": "2026-01-01T00:00:00Z"}).to_string()).unwrap();
    }

    fn is_fetched_again(&self) {
        self.an_hour_passes();
        assert_eq!(self.hook("UserPromptSubmit", &json!({})), None);
        self.fetch_ends_as("branch_fetch.fetched");
    }

    fn checkout(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let git = self.at("repo/.git");
        ["index", "HEAD", "FETCH_HEAD", "refs/heads/main", "config"]
            .map(|name| git.join(name))
            .into_iter()
            .chain(
                std::fs::read_dir(self.at("repo"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| path.is_file()),
            )
            .map(|path| (path.clone(), std::fs::read(&path).unwrap_or_default()))
            .collect()
    }
}

fn reached(marker: &Path) -> usize {
    std::fs::read_to_string(marker).map_or(0, |text| text.lines().count())
}

#[test]
fn a_push_during_a_session_brings_one_line_at_the_next_call_after_the_fetch() {
    let world = World::new();
    world.starts();
    std::fs::write(world.at("repo/mine.txt"), "mine").unwrap();
    std::fs::write(world.at("repo/a.txt"), "mine").unwrap();
    let onto_a = world.origin_gets("a.txt", "Say good day");
    world.origin_gets("b.txt", "Say good night");
    let onto_mine = world.origin_gets("mine.txt", "Add a file of the same name");
    assert_eq!(world.calls_a_tool(), None, "nothing is fetched yet");
    let before = world.checkout();
    world.fetch_ends_as("branch_fetch.fetched");
    assert_eq!(world.checkout(), before);

    assert_eq!(world.hook("PostToolUse", &json!({"agent_id": "a1"})), None);
    let told = world.calls_a_tool().unwrap();
    assert_eq!(
        told,
        format!(
            "origin/main has moved since this session started: this checkout lacks 3 commits, and 2 touch files changed here: {onto_mine} \"Add a file of the same name\" (mine.txt), {onto_a} \"Say good day\" (a.txt)."
        )
    );
    assert_eq!(world.calls_a_tool(), None, "it is told once");
    assert_eq!(world.checkout(), before);
}

#[test]
fn after_the_first_move_only_commits_onto_the_checkouts_files_are_told() {
    let world = World::new();
    world.git("repo", &["checkout", "-q", "-b", "side"]);
    world.commits("repo", &["a.txt"], "Mine");
    world.starts();
    world.origin_gets("b.txt", "One");
    world.fetch_ends_as("branch_fetch.fetched");
    assert_eq!(
        world.calls_a_tool().unwrap(),
        "origin/main has moved since this session started: this checkout lacks 1 commit, which touches no file changed here."
    );

    world.origin_gets("b.txt", "Two");
    world.is_fetched_again();
    assert_eq!(world.calls_a_tool(), None);

    let onto_a = world.origin_gets("a.txt", "Three");
    world.is_fetched_again();
    let told = world.calls_a_tool().unwrap();
    assert!(
        told.ends_with(&format!(
            "lacks 3 commits, and 1 touches files changed here: {onto_a} \"Three\" (a.txt)."
        )),
        "{told}"
    );

    world.origin_gets("b.txt", "Four");
    world.is_fetched_again();
    assert_eq!(world.calls_a_tool(), None, "a commit is named once");
}

#[test]
fn a_checkout_behind_at_the_start_is_told_of_all_it_lacks_once_the_branch_moves() {
    let world = World::new();
    world.git("repo", &["checkout", "-q", "-b", "side"]);
    world.commits("repo", &["a.txt"], "Mine");
    let onto_a = world.origin_gets("a.txt", "Before the session");
    world.origin_gets("b.txt", "Also before the session");
    world.git("repo", &["fetch", "-q", "origin"]);
    let start = world.starts();
    assert!(start.contains("2 behind"), "{start}");
    world.fetch_ends_as("branch_fetch.fetched");
    assert_eq!(world.calls_a_tool(), None, "the branch has not moved yet");

    world.origin_gets("b.txt", "During the session");
    world.is_fetched_again();
    assert_eq!(
        world.calls_a_tool().unwrap(),
        format!(
            "origin/main has moved since this session started: this checkout lacks 3 commits, and 1 touches files changed here: {onto_a} \"Before the session\" (a.txt)."
        )
    );

    world.origin_gets("b.txt", "Later in the session");
    world.is_fetched_again();
    assert_eq!(world.calls_a_tool(), None, "a commit is named once");
}

#[test]
fn a_fetch_that_brings_nothing_new_or_what_the_checkout_has_is_not_told() {
    let world = World::new();
    world.starts();
    world.fetch_ends_as("branch_fetch.fetched");
    assert_eq!(world.calls_a_tool(), None);
    world.commits("repo", &["a.txt"], "Mine");
    world.git("repo", &["push", "-q", "origin", "main"]);
    world.is_fetched_again();
    assert_eq!(world.calls_a_tool(), None);
}

#[test]
fn a_remote_that_hangs_delays_no_start_and_all_sessions_share_one_fetch() {
    let world = World::new();
    os::write_program(world.at("bin/upload-pack"), HANGS).unwrap();
    let hangs = world.at("bin/upload-pack").display().to_string();
    world.git("repo", &["config", "remote.origin.uploadpack", &hangs]);
    let marker = world.at("bin/reached");
    world.starts();
    assert_eq!(reached(&marker), 0, "the start hook itself asks no remote");
    let asked = world.takes_what_was_asked().unwrap();
    assert!(asked.contains(&String::from("fetch-branch")), "{asked:?}");

    world.service_starts(&asked);
    until("the fetch hangs", || reached(&marker) == 1);
    world.git("repo", &["worktree", "add", "-q", "../tree"]);
    let another = json!({"session_id": "another", "cwd": world.at("tree")});
    world.hook("SessionStart", &another).unwrap();
    world.hook("PostToolUse", &another);
    assert_eq!(world.takes_what_was_asked(), None);

    let second = world.command(&["fetch-branch"]).output().unwrap();
    assert!(second.status.success(), "{second:?}");
    assert_eq!(world.logged("branch_fetch.left_to_another"), 1);
    assert_eq!(reached(&marker), 1);
}

#[test]
fn a_remote_that_is_gone_or_asks_for_a_password_brings_no_prompt_no_word_and_no_early_retry() {
    let world = World::new();
    os::write_program(world.at("bin/askpass"), ASKS_FOR_A_PASSWORD).unwrap();
    let askpass = world.at("bin/askpass").display().to_string();
    world.git("repo", &["config", "core.askPass", &askpass]);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let wants_a_password = format!("http://{}/r.git", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"r\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let gone = world.at("gone.git").display().to_string();
    world.starts();
    for (n, url) in [gone, wants_a_password].iter().enumerate() {
        world.git("repo", &["remote", "set-url", "origin", url]);
        if n > 0 {
            world.an_hour_passes();
            assert_eq!(world.calls_a_tool(), None);
        }
        world.fetch_ends_as("branch_fetch.failed");
        assert_eq!(world.calls_a_tool(), None);
        assert_eq!(world.hook("UserPromptSubmit", &json!({})), None);
        assert_eq!(world.takes_what_was_asked(), None, "no retry yet");
    }
    assert!(!world.at("bin/prompted").exists());
}

#[test]
fn the_start_text_counts_the_background_fetch() {
    let world = World::new();
    let old = "2026-01-01T00:00:00Z";
    for log in ["refs/remotes/origin/main", "refs/remotes/origin/HEAD"] {
        let log = world.at("repo/.git/logs").join(log);
        let _ = std::fs::remove_file(log);
    }
    let told = world.starts();
    assert!(
        told.contains("as last fetched, at a time git did not"),
        "{told}"
    );
    world.fetch_ends_as("branch_fetch.fetched");
    let told = world.starts();
    assert!(told.contains("Level with origin/main as fetched"), "{told}");
    let fetched = world.at("repo/.git/wf-fetch/origin%2fmain/fetched.json");
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&fetched).unwrap()).unwrap();
    kept["at"] = json!(old);
    std::fs::write(&fetched, kept.to_string()).unwrap();
    let told = world.starts();
    assert!(told.contains("as last fetched"), "{told}");
}

#[test]
fn a_lanes_session_is_told_nothing_and_fetches_nothing() {
    let world = World::new();
    let mut lanes = world.command(&["hook", "claude-code"]);
    lanes.envs([("WF_UNIT", "7"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "9")]);
    world.hears(lanes, "SessionStart", &json!({}));
    assert_eq!(world.takes_what_was_asked(), None);
}
