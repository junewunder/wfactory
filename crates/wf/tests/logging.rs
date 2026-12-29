#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
use serde_json::Value;
use test_services::{command_in_world, until};

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

fn log_db(state_dir: &Path) -> Connection {
    Connection::open(state_dir.join("log.db")).unwrap()
}

fn strings(conn: &Connection, sql: &str) -> Vec<String> {
    conn.prepare(sql)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn state_dir_prints_the_resolved_dir_and_logs_its_cmd_span() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), temp.path())
        .args(["state-dir", "--state-dir"])
        .arg(&state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        state_dir.display().to_string()
    );

    let conn = log_db(&state_dir);
    let (span, invocation, fields, closed, busy): (i64, String, String, Option<i64>, Option<i64>) =
        conn.query_row(
            "SELECT id, invocation, fields, closed_at, busy_ns FROM span WHERE name = 'cmd'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(invocation.len(), 36);
    assert_eq!(fields, r#"{"command":"state-dir"}"#);
    assert!(closed.is_some());
    assert!(busy.is_some());
    let (end_span, ok): (Option<i64>, bool) = conn
        .query_row(
            "SELECT span, json_extract(fields, '$.ok') FROM event WHERE name = 'cmd.end'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((end_span, ok), (Some(span), true));
}

#[test]
fn the_guard_flushes_every_row_before_the_process_exits() {
    let temp = tempfile::tempdir().unwrap();
    assert!(
        wf(temp.path(), &["tracker", "add", "flushed"])
            .status
            .success()
    );
    let conn = log_db(temp.path());
    let commands = strings(
        &conn,
        "SELECT command || ':' || ok || ':' || (closed_at IS NOT NULL) FROM command",
    );
    assert_eq!(commands, vec!["tracker add:1:1"]);
    let names = strings(
        &conn,
        "SELECT name FROM event WHERE name <> 'build.hashed' ORDER BY id",
    );
    assert_eq!(
        names,
        vec!["factories_here.entered", "unit.added", "cmd.end"]
    );
}

fn stderr_of(state_dir: &Path, args: &[&str]) -> String {
    let output = wf(state_dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn owner_commands_print_nothing_on_stderr_and_still_log_their_events_and_v_shows_them() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    for args in [
        &["tracker", "add", "one"][..],
        &["tracker", "claim", "--holder", "lane"],
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "no paint",
        ],
        &["tracker", "requeue", "1"],
    ] {
        assert_eq!(stderr_of(state_dir, args), "", "{args:?}");
    }
    let logged = strings(
        &log_db(state_dir),
        "SELECT c.command || ':' || e.level || ':' || e.name
         FROM event e JOIN command c ON c.invocation = e.invocation
         WHERE c.command IN ('tracker add', 'tracker requeue')
           AND e.name IN ('unit.added', 'transition', 'cmd.end')
         ORDER BY e.id",
    );
    assert_eq!(
        logged,
        [
            "tracker add:INFO:unit.added",
            "tracker add:DEBUG:cmd.end",
            "tracker requeue:INFO:transition",
            "tracker requeue:DEBUG:cmd.end",
        ]
    );

    let info = stderr_of(state_dir, &["-v", "tracker", "drop", "1"]);
    assert!(
        info.contains("INFO") && info.contains("transition"),
        "{info}"
    );
    assert!(!info.contains("cmd.end"), "{info}");
    let debug = stderr_of(state_dir, &["-vv", "tracker", "list"]);
    assert!(
        debug.contains("DEBUG") && debug.contains("cmd.end"),
        "{debug}"
    );
}

#[test]
fn every_row_of_one_process_carries_its_invocation() {
    let temp = tempfile::tempdir().unwrap();
    wf(temp.path(), &["tracker", "add", "one"]);
    wf(temp.path(), &["tracker", "claim", "--holder", "lane"]);
    let conn = log_db(temp.path());
    let per_invocation = strings(
        &conn,
        "SELECT DISTINCT invocation FROM (SELECT invocation FROM span UNION ALL SELECT invocation FROM event)",
    );
    assert_eq!(per_invocation.len(), 2);
    for invocation in &per_invocation {
        assert_eq!(invocation.len(), 36, "{invocation}");
    }
    let unlabelled: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM span WHERE invocation = '')
                  + (SELECT count(*) FROM event WHERE invocation = '')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unlabelled, 0);
    let claim_rows = strings(
        &conn,
        "SELECT DISTINCT e.invocation FROM event e WHERE e.name = 'transition'",
    );
    let claim_span = strings(
        &conn,
        "SELECT invocation FROM command WHERE command = 'tracker claim'",
    );
    assert_eq!(claim_rows, claim_span);
}

#[test]
fn two_processes_at_once_both_land_all_their_rows() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    drop(store::Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap());
    std::thread::scope(|scope| {
        for lane in 0..2 {
            scope.spawn(move || {
                for n in 0..10 {
                    let output = wf(
                        state_dir,
                        &["tracker", "add", &format!("lane {lane} unit {n}")],
                    );
                    assert!(output.status.success(), "{output:?}");
                    let stderr = String::from_utf8(output.stderr).unwrap();
                    assert!(!stderr.contains("warning"), "{stderr}");
                }
            });
        }
    });
    let conn = log_db(state_dir);
    let finished: i64 = conn
        .query_row(
            "SELECT count(*) FROM command WHERE ok = 1 AND closed_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(finished, 20);
    let added: i64 = conn
        .query_row(
            "SELECT count(DISTINCT invocation) FROM event WHERE name = 'unit.added'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(added, 20);
}

#[test]
fn a_log_that_cannot_be_written_warns_once_and_the_command_still_runs() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("log.db")).unwrap();
    let output = wf(temp.path(), &["tracker", "add", "unlogged"]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.matches("warning: not logging to").count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "added unit 1: unlogged\n"
    );
}

#[test]
fn json_mode_prints_one_json_value() {
    let temp = tempfile::tempdir().unwrap();
    let output = wf(temp.path(), &["--json", "state-dir"]);
    assert!(output.status.success(), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["state_dir"], temp.path().display().to_string());
}

struct Repository(tempfile::TempDir);

impl Repository {
    fn new() -> Repository {
        let repository = Repository(tempfile::tempdir().unwrap());
        repository.git(&["init", "-q"]);
        repository
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(args)
            .current_dir(self.0.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn wf(&self, args: &[&str]) -> Output {
        let ran = command_in_world(
            env!("CARGO_BIN_EXE_wf-without-guides"),
            &self.0.path().join(".git"),
        )
        .args(args)
        .current_dir(self.0.path())
        .output()
        .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        ran
    }

    fn sees_nothing(&self) {
        assert_eq!(self.git(&["status", "--porcelain"]), "");
        assert_eq!(self.git(&["clean", "-nd"]), "");
        self.git(&["add", "-A"]);
        assert_eq!(self.git(&["ls-files"]), "");
    }
}

#[test]
fn git_sees_nothing_of_a_state_directory_wherever_it_is_in_the_repository() {
    for (args, state_dir) in [
        (&["tracker", "add", "one"][..], ".wf"),
        (
            &["--state-dir", "kept/state", "tracker", "add", "one"],
            "kept/state",
        ),
    ] {
        let repository = Repository::new();
        repository.wf(args);
        assert!(
            repository
                .0
                .path()
                .join(state_dir)
                .join("state.db")
                .exists()
        );
        assert!(!repository.0.path().join(".gitignore").exists());
        repository.sees_nothing();
    }
}

#[test]
fn a_state_directory_of_an_older_build_is_ignored_once_a_command_opens_it() {
    let repository = Repository::new();
    repository.wf(&["tracker", "add", "one"]);
    std::fs::remove_file(repository.0.path().join(".wf/.gitignore")).unwrap();
    assert_ne!(repository.git(&["status", "--porcelain"]), "");
    repository.wf(&["tracker", "list"]);
    repository.sees_nothing();
}

#[test]
fn an_ignore_file_already_in_the_state_directory_is_left_as_it_is() {
    let repository = Repository::new();
    let ignore = repository.0.path().join(".wf/.gitignore");
    std::fs::create_dir(ignore.parent().unwrap()).unwrap();
    for own in ["", "*\n!notes\n"] {
        std::fs::write(&ignore, own).unwrap();
        repository.wf(&["tracker", "add", "one"]);
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), own);
    }
}

#[test]
fn a_command_that_reads_answers_where_the_ignore_file_cannot_be_written_and_says_so() {
    let repository = Repository::new();
    repository.wf(&["tracker", "add", "one"]);
    let state_dir = repository.0.path().join(".wf");
    std::fs::remove_file(state_dir.join(".gitignore")).unwrap();
    let allow = |mode| {
        std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o555);
    let writes_anyway = std::fs::write(state_dir.join("probe"), "").is_ok();
    let read = (!writes_anyway).then(|| repository.wf(&["state-dir"]));
    allow(0o755);
    let Some(read) = read else { return };
    let (told, warned) = (
        String::from_utf8(read.stdout).unwrap(),
        String::from_utf8(read.stderr).unwrap(),
    );
    assert!(told.trim_end().ends_with(".wf"), "{told}");
    assert!(
        warned.contains("warning: git may add or clean away the state directory"),
        "{warned}"
    );
}

fn holds_back_writers_of(database: &Path) -> Connection {
    let mut held = Connection::open(database).unwrap();
    held.busy_handler(Some(os::retry_while_busy)).unwrap();
    held.execute_batch("BEGIN IMMEDIATE").unwrap();
    held
}

struct LosesProcesses {
    temp: tempfile::TempDir,
}

impl LosesProcesses {
    const DROPS_LOGGED: &str = "SELECT subject || ' ' || at FROM transition
                                WHERE event = 'drop' ORDER BY subject";
    const DROPS_SAVED: &str = "SELECT subject || ' ' || (at * 1000) FROM transition
                               WHERE event = 'drop' ORDER BY subject";

    fn with_units(titles: &[&str]) -> LosesProcesses {
        let world = LosesProcesses {
            temp: tempfile::tempdir().unwrap(),
        };
        for title in titles {
            world.runs(&["tracker", "add", title]);
        }
        world
    }

    fn starts_a_log_no_command_has_compared(&self) {
        let log = self.database("log.db");
        std::fs::remove_file(&log).unwrap();
        let failed = |error| panic!("the log writer failed: {error}");
        drop(logdb::open(&log, String::from("before"), failed).unwrap());
    }

    fn database(&self, name: &str) -> PathBuf {
        self.temp.path().join("state").join(name)
    }

    fn state(&self) -> Connection {
        Connection::open(self.database("state.db")).unwrap()
    }

    fn log(&self) -> Connection {
        Connection::open(self.database("log.db")).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let program = Path::new(env!("CARGO_BIN_EXE_wf-without-guides"));
        let mut command = support::apart_from_a_surrounding_factory(program, self.temp.path());
        command
            .args(args)
            .env("WF_STATE_DIR", self.temp.path().join("state"))
            .current_dir(self.temp.path());
        command
    }

    fn runs(&self, args: &[&str]) -> String {
        let ran = self.command(args).output().unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stderr).unwrap()
    }

    fn drops_a_unit_and_is_killed_before_it_logs_that(&self, unit: &str) {
        let commands = "SELECT invocation FROM command WHERE command = 'tracker drop'";
        let commands_before = strings(&self.log(), commands).len();
        let drops_before = strings(&self.state(), Self::DROPS_SAVED).len();
        let logged_before = strings(&self.log(), Self::DROPS_LOGGED);

        let no_change_is_saved = holds_back_writers_of(&self.database("state.db"));
        let mut killed = self.command(&["tracker", "drop", unit]).spawn().unwrap();
        until("the command opens the log", || {
            strings(&self.log(), commands).len() > commands_before
        });
        let no_line_is_logged = holds_back_writers_of(&self.database("log.db"));
        drop(no_change_is_saved);
        until("the command saves its change", || {
            strings(&self.state(), Self::DROPS_SAVED).len() > drops_before
        });
        killed.kill().unwrap();
        killed.wait().unwrap();
        drop(no_line_is_logged);

        assert_eq!(strings(&self.log(), Self::DROPS_LOGGED), logged_before);
    }

    fn a_minute_passes(&self) {
        self.state()
            .execute("UPDATE transition SET at = at - 60000", [])
            .unwrap();
        self.log()
            .execute_batch(
                "UPDATE span SET opened_at = opened_at - 60000000;
                 UPDATE event SET at = at - 60000000;",
            )
            .unwrap();
    }
}

#[test]
fn a_change_saved_by_a_process_killed_before_it_logged_it_is_logged_once_by_the_next_to_open_the_store()
 {
    let world = LosesProcesses::with_units(&["one", "two"]);
    world.starts_a_log_no_command_has_compared();
    world.drops_a_unit_and_is_killed_before_it_logs_that("1");
    world.a_minute_passes();
    world.drops_a_unit_and_is_killed_before_it_logs_that("2");
    world.a_minute_passes();

    let saved = strings(&world.state(), LosesProcesses::DROPS_SAVED);
    assert_eq!(saved.len(), 2);
    for _ in 0..2 {
        world.runs(&["tracker", "list"]);
        assert_eq!(strings(&world.log(), LosesProcesses::DROPS_LOGGED), saved);
    }
    let added = "SELECT name FROM event WHERE json_extract(fields, '$.added_later')";
    assert_eq!(strings(&world.log(), added), ["transition", "transition"]);
}

#[test]
fn a_newer_log_that_is_refused_is_left_as_it_is_and_what_it_lacks_is_added_once_it_is_understood() {
    let world = LosesProcesses::with_units(&["one"]);
    world.drops_a_unit_and_is_killed_before_it_logs_that("1");
    world.a_minute_passes();
    let version = |version: i64| {
        world
            .log()
            .pragma_update(None, "user_version", version)
            .unwrap();
    };
    let rows = || {
        strings(
            &world.log(),
            "SELECT 'event ' || id || name || fields FROM event
             UNION ALL SELECT 'span ' || id || name || fields FROM span ORDER BY 1",
        )
    };

    version(2);
    let before = rows();
    let said = world.runs(&["tracker", "list"]);
    assert!(said.contains("newer than this wf understands"), "{said}");
    assert_eq!(rows(), before);

    version(1);
    world.runs(&["tracker", "list"]);
    assert_eq!(
        strings(&world.log(), LosesProcesses::DROPS_LOGGED),
        strings(&world.state(), LosesProcesses::DROPS_SAVED)
    );
}
