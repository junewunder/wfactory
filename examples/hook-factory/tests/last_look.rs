#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const EARLIER: &str = "0193b3c4-earlier";
const IDLE: &str = "0193b3c4-idle";
const NEXT: &str = "0193b3c4-next";
const ENDED: &str = "The last session to leave something here stopped ";
const OPEN: &str = "A session still open here last stopped ";
const TRIES_ON_A_BUSY_MACHINE: usize = 20;
const MANY: usize = 10_000;

struct World {
    dir: tempfile::TempDir,
    services: StandIn,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn write(folder: &Path, name: &str, text: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let services = StandIn::install(dir.path().join("services")).unwrap();
        let world = World { dir, services };
        let repo = world.repo();
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for name in ["one", "two", "three", "sub/four"] {
            write(&repo, name, "first\n");
        }
        world.commits("first");
        git(&repo, &["init", "-q", "--bare", "../origin.git"]);
        git(&repo, &["remote", "add", "origin", "../origin.git"]);
        git(&repo, &["push", "-q", "origin", "main"]);
        let made = world.command(&["job", "sweep"]).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        world
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn commits(&self, message: &str) {
        git(&self.repo(), &["add", "--all"]);
        git(&self.repo(), &["commit", "-q", "-m", message]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        let path = std::env::var_os("PATH").unwrap();
        let path =
            std::iter::once(self.services.dir().to_path_buf()).chain(std::env::split_paths(&path));
        command
            .args(args)
            .current_dir(self.repo())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", self.folder(""))
            .env("WF_STATE_DIR", self.folder("state"))
            .env("HOOK_HANDLERS", "looks-first,looks-last")
            .env("HOOK_LEFT", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("T3CODE_THREAD_ID")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook_of(&self, mut command: Command, session: &str, event: &str, fields: &Value) -> Output {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert_eq!(self.failures(), Vec::<String>::new());
        output
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> Output {
        self.hook_of(
            self.command(&["hook", "claude-code"]),
            session,
            event,
            fields,
        )
    }

    fn told_by(&self, command: impl Fn() -> Command, session: &str, source: &str) -> String {
        let mut told = String::new();
        for _ in 0..TRIES_ON_A_BUSY_MACHINE {
            let start = json!({"source": source});
            let output = self.hook_of(command(), session, "SessionStart", &start);
            told = if output.stdout.is_empty() {
                String::new()
            } else {
                let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
                let text = &answer["hookSpecificOutput"]["additionalContext"];
                text.as_str().unwrap().to_owned()
            };
            if !told.contains("(slow)") {
                break;
            }
        }
        told
    }

    fn told_to(&self, session: &str, source: &str) -> String {
        self.told_by(|| self.command(&["hook", "claude-code"]), session, source)
    }

    fn starts(&self, session: &str) -> String {
        self.told_to(session, "startup")
    }

    fn stops(&self, session: &str) {
        let output = self.hook(session, "Stop", &json!({}));
        assert!(output.stdout.is_empty(), "{output:?}");
    }

    fn ends(&self, session: &str) {
        self.hook(session, "SessionEnd", &json!({"reason": "other"}));
    }

    fn sql(&self, database: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.folder("state").join(database)).unwrap()
    }

    fn failures(&self) -> Vec<String> {
        self.sql("log.db")
            .prepare("SELECT name || ' ' || fields FROM event WHERE name IN ('hook.failed', 'hook.panicked', 'hook.over_time') OR (name = 'hook.start_line_left_out' AND fields LIKE '%failed%')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn stopped_hours_ago(&self, hours: i64) {
        self.sql("state.db")
            .execute(
                "UPDATE last_look SET looked_at = looked_at - ?1",
                [hours * 3_600_000],
            )
            .unwrap();
    }

    fn runs_a_job_of(&self, session: &str, id: i64) {
        let name = format!("wf-test-{id}");
        let ran = command_in_world(self.services.systemd_run(), self.dir.path())
            .args(["--user", "--unit", &name])
            .arg(format!("--working-directory={}", self.repo().display()))
            .arg("-p")
            .arg(format!(
                "StandardOutput=append:{}",
                self.folder("output").display()
            ))
            .args(["--", "sleep", "300"])
            .env(RUNTIME_DIR_ENV, self.services.runtime_dir())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let holder: String = format!("claude-session-{session}")
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let spec = json!({
            "command": ["sleep", "300"],
            "dir": self.repo(),
            "output": self.folder("output"),
            "memory_max": null,
            "stop_timeout": "PT10S",
            "env_names": [],
        });
        self.sql("state.db")
            .execute(
                "INSERT INTO job (id, name, tag, state, spec, launched_at) VALUES (?1, ?2, ?3, 'running', ?4, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
                rusqlite::params![id, name, format!("oserver.h{holder}.j{id}.r1.l600000"), spec.to_string()],
            )
            .unwrap();
    }

    fn stops_the_job(&self, id: i64) {
        let ran = command_in_world(self.services.systemctl(), self.dir.path())
            .args(["--user", "stop", &format!("wf-test-{id}.service")])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for service in self.services.started() {
            let _ = command_in_world(self.services.systemctl(), self.dir.path())
                .args(["--user", "stop", &service])
                .output();
        }
    }
}

#[test]
fn a_file_nobody_touched_since_is_told_apart_from_one_that_was_edited_again() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "three", "theirs\n");
    assert_eq!(world.starts(EARLIER), "");
    write(&repo, "one", "left\n");
    write(&repo, "two", "left\n");
    write(&repo, "new/a", "left\n");
    write(&repo, "new/b", "left\n");
    std::fs::remove_file(repo.join("sub/four")).unwrap();
    world.stops(EARLIER);
    world.ends(EARLIER);
    world.stopped_hours_ago(2);
    write(&repo, "two", "again\n");
    write(&repo, "new/b", "again\n");
    write(&repo, "new/c", "somebody's\n");
    let status = git(&repo, &["status", "--porcelain"]);
    assert_eq!(
        world.starts(NEXT),
        format!(
            "{ENDED}2 hours ago. 3 uncommitted files are as it left them: new/a, one, sub/four. 2 uncommitted files it left were changed since: new/b, two."
        )
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), status);
    assert_eq!(git(&repo, &["stash", "list"]), "");
}

#[test]
fn a_file_written_again_with_the_same_content_is_as_that_session_left_it() {
    let world = World::new();
    world.starts(EARLIER);
    write(&world.repo(), "one", "left\n");
    world.ends(EARLIER);
    write(&world.repo(), "one", "left\n");
    let told = world.starts(NEXT);
    assert!(
        told.ends_with(" 1 uncommitted file is as it left it: one."),
        "{told}"
    );
}

#[test]
fn nothing_left_brings_no_line() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    world.starts(EARLIER);
    world.stops(EARLIER);
    world.ends(EARLIER);
    assert_eq!(world.starts(NEXT), "", "what was there before is not its");

    write(&repo, "two", "mine\n");
    world.stops(NEXT);
    world.ends(NEXT);
    world.commits("both");
    git(&repo, &["push", "-q", "origin", "main"]);
    assert_eq!(world.starts("a-third"), "", "all of it is pushed by now");
}

#[test]
fn a_session_is_not_told_of_itself_and_one_in_a_lane_is_told_nothing() {
    let world = World::new();
    world.starts(EARLIER);
    write(&world.repo(), "one", "left\n");
    world.stops(EARLIER);
    for source in ["compact", "resume"] {
        assert_eq!(world.told_to(EARLIER, source), "", "{source}");
    }
    let in_a_lane = || {
        let mut command = world.command(&["hook", "claude-code"]);
        command.envs([("WF_UNIT", "7"), ("WF_ATTEMPT", "1"), ("WF_EFFECT", "9")]);
        command
    };
    assert_eq!(world.told_by(in_a_lane, NEXT, "startup"), "");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc the app that runs a session"
)]
fn a_session_still_open_is_not_called_the_last_until_its_process_is_gone() {
    let world = World::new();
    let mut app = Command::new("sleep").arg("300").spawn().unwrap();
    let pid = app.id().to_string();
    let within_the_app = || {
        let mut command = world.command(&["hook", "claude-code"]);
        command.env("CLAUDE_PID", &pid);
        command
    };
    world.told_by(within_the_app, EARLIER, "startup");
    write(&world.repo(), "one", "left\n");
    world.hook_of(within_the_app(), EARLIER, "Stop", &json!({}));
    let one = " 1 uncommitted file is as it left it: one.";
    let told = world.starts(NEXT);
    assert!(told.starts_with(OPEN) && told.ends_with(one), "{told}");
    let told = world.told_by(within_the_app, "after-it", "startup");
    assert!(
        told.starts_with(ENDED) && told.ends_with(one),
        "an app has one session at a time: {told}"
    );
    app.kill().unwrap();
    app.wait().unwrap();
    let told = world.starts("a-third");
    assert!(told.starts_with(ENDED) && told.ends_with(one), "{told}");
}

#[test]
fn a_session_that_leaves_nothing_does_not_hide_what_the_one_before_it_left() {
    let world = World::new();
    world.starts(EARLIER);
    write(&world.repo(), "one", "left\n");
    world.ends(EARLIER);
    let told = world.starts(IDLE);
    world.stops(IDLE);
    world.ends(IDLE);
    assert!(told.contains("as it left it: one."), "{told}");
    assert_eq!(world.starts(NEXT), told);
}

#[test]
fn files_of_a_session_whose_start_nobody_heard_are_not_called_its_own() {
    let world = World::new();
    write(&world.repo(), "one", "whose\n");
    world.stops(EARLIER);
    world.ends(EARLIER);
    let told = world.starts(NEXT);
    assert!(
        told.ends_with(" ago. 1 uncommitted file may be older than it: one."),
        "{told}"
    );
}

#[test]
fn a_new_file_in_a_folder_that_was_untracked_is_named_whatever_was_left_before() {
    let world = World::new();
    let repo = world.repo();
    world.starts(EARLIER);
    write(&repo, "one", "left\n");
    world.ends(EARLIER);
    write(&repo, "drafts/theirs", "the person's\n");
    world.starts("the-writer");
    write(&repo, "drafts/plan.md", "left\n");
    world.stops("the-writer");
    world.ends("the-writer");
    let told = world.starts(IDLE);
    assert!(
        told.ends_with(" ago. 1 uncommitted file may be older than it: drafts/plan.md."),
        "{told}"
    );
    write(&repo, "drafts/plan.md", "again\n");
    let told = world.starts(NEXT);
    assert!(
        told.ends_with(
            " ago. 1 uncommitted file may be older than it and was changed since: drafts/plan.md."
        ),
        "{told}"
    );
}

#[test]
fn a_session_whose_start_nobody_heard_hides_an_earlier_one_only_with_a_file_not_on_record() {
    let world = World::new();
    let repo = world.repo();
    world.starts(EARLIER);
    write(&repo, "one", "left\n");
    world.ends(EARLIER);
    world.stops(IDLE);
    let told = world.starts(NEXT);
    assert!(told.contains(" as it left it: one."), "{told}");
    write(&repo, "one", "again\n");
    world.stops("unheard");
    let told = world.starts(NEXT);
    assert!(told.contains(" may be older than it: one."), "{told}");
}

#[test]
fn commits_made_during_the_session_count_until_a_remote_branch_holds_them() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "the person's\n");
    world.commits("before it began");
    world.starts(EARLIER);
    write(&repo, "one", "a\n");
    world.commits("a");
    git(&repo, &["switch", "-q", "-c", "side"]);
    write(&repo, "one", "b\n");
    world.commits("b");
    git(&repo, &["commit", "-q", "--amend", "-m", "b, said better"]);
    git(&repo, &["switch", "-q", "main"]);
    world.stops(EARLIER);
    world.ends(EARLIER);
    let told = world.starts(NEXT);
    assert!(
        told.ends_with(" ago. 2 commits made during it are on no remote branch."),
        "{told}"
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    let told = world.starts(NEXT);
    assert!(
        told.ends_with(" ago. 1 commit made during it is on no remote branch."),
        "{told}"
    );
    git(&repo, &["push", "-q", "origin", "side"]);
    assert_eq!(world.starts(NEXT), "");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "puts a program in place of systemd-run"
)]
fn the_jobs_of_that_session_that_still_run_are_named_and_left_running() {
    let world = World::new();
    world.starts(EARLIER);
    world.runs_a_job_of(EARLIER, 41);
    world.runs_a_job_of(EARLIER, 42);
    world.runs_a_job_of("another", 43);
    world.stops(EARLIER);
    world.ends(EARLIER);
    let told = world.starts(NEXT);
    assert!(told.ends_with(" ago. Its jobs 41, 42 still run."), "{told}");
    world.stops_the_job(41);
    let told = world.starts(NEXT);
    assert!(told.ends_with(" ago. Its job 42 still runs."), "{told}");
    world.stops_the_job(42);
    assert_eq!(world.starts(NEXT), "");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "puts a program in place of systemd-run"
)]
fn a_job_started_after_a_clear_is_that_sessions_though_its_server_is_older() {
    let world = World::new();
    let pid = std::process::id().to_string();
    let within_the_app = || {
        let mut command = world.command(&["hook", "claude-code"]);
        command.env("CLAUDE_PID", &pid);
        command
    };
    world.told_by(within_the_app, EARLIER, "startup");
    let cleared = json!({"reason": "clear"});
    world.hook_of(within_the_app(), EARLIER, "SessionEnd", &cleared);
    world.told_by(within_the_app, "after-the-clear", "clear");
    world.runs_a_job_of(EARLIER, 41);
    world.hook_of(within_the_app(), "after-the-clear", "Stop", &json!({}));
    let told = world.starts(NEXT);
    assert!(
        told.starts_with(OPEN) && told.ends_with(" Its job 41 still runs."),
        "{told}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "puts a program in place of systemd-run"
)]
fn a_job_started_before_a_clear_is_not_the_next_sessions_and_hides_nothing() {
    let world = World::new();
    let pid = std::process::id().to_string();
    let within_the_app = || {
        let mut command = world.command(&["hook", "claude-code"]);
        command.env("CLAUDE_PID", &pid);
        command
    };
    world.told_by(within_the_app, EARLIER, "startup");
    write(&world.repo(), "one", "left\n");
    world.runs_a_job_of(EARLIER, 41);
    world.hook_of(within_the_app(), EARLIER, "Stop", &json!({}));
    let cleared = json!({"reason": "clear"});
    world.hook_of(within_the_app(), EARLIER, "SessionEnd", &cleared);
    world.told_by(within_the_app, IDLE, "clear");
    world.hook_of(within_the_app(), IDLE, "Stop", &json!({}));
    let told = world.starts(NEXT);
    assert!(
        told.starts_with(ENDED) && told.ends_with(" as it left it: one. Its job 41 still runs."),
        "{told}"
    );
}

#[test]
fn without_a_reflog_the_commits_up_to_its_last_head_count_and_without_a_remote_none_do() {
    let world = World::new();
    let repo = world.repo();
    git(&repo, &["config", "core.logAllRefUpdates", "false"]);
    std::fs::remove_dir_all(repo.join(".git/logs")).unwrap();
    world.starts(EARLIER);
    write(&repo, "one", "a\n");
    world.commits("a");
    world.ends(EARLIER);
    write(&repo, "one", "b\n");
    world.commits("b, by the person");
    let told = world.starts(NEXT);
    assert!(told.contains(" 1 commit made during it is on"), "{told}");
    git(&repo, &["remote", "remove", "origin"]);
    assert_eq!(world.starts(NEXT), "");
}

#[test]
fn ten_thousand_files_are_counted_in_time_also_when_they_lie_in_a_new_folder() {
    for folder in ["", "many/"] {
        let world = World::new();
        let repo = world.repo();
        world.starts(EARLIER);
        for number in 0..MANY {
            write(&repo, &format!("{folder}f{number:05}"), "left\n");
        }
        world.stops(EARLIER);
        world.ends(EARLIER);
        write(&repo, &format!("{folder}f00000"), "again\n");
        let mut quickest = Duration::MAX;
        let mut told = String::new();
        for _ in 0..5 {
            #[expect(
                clippy::disallowed_methods,
                reason = "the test measures how long the hook holds up its session"
            )]
            let began = Instant::now();
            told = world.starts(NEXT);
            quickest = quickest.min(began.elapsed());
        }
        assert!(quickest < Duration::from_secs(1), "{quickest:?} at best");
        let said = format!(
            " ago. 9999 uncommitted files are as it left them: {folder}f00001, {folder}f00002, {folder}f00003 and 9996 more. 1 uncommitted file it left was changed since: {folder}f00000."
        );
        assert!(told.ends_with(&said), "{told}");
    }
}
