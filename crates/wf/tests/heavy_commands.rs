#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::{RUNTIME_DIR_ENV, StandIn, command_in_world};

const TOKEN: &str = "ghp_0a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R";

#[derive(Clone, Copy)]
enum Ends {
    Well,
    Badly,
    AtTheLimit,
    InTheBackground,
}

struct World {
    dir: tempfile::TempDir,
    sessions: usize,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir, sessions: 0 };
        std::fs::create_dir_all(world.repo().join("web")).unwrap();
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(world.repo())
            .status()
            .unwrap();
        assert!(made.success());
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.repo().join(".wf")
    }

    fn session(&mut self, calls: &[(&str, i64, Ends)]) {
        self.sessions += 1;
        let name = format!("session-{}", self.sessions);
        self.file(&format!("{name}.jsonl"), &name, false, calls);
    }

    fn file(&self, file: &str, session: &str, by_subagent: bool, calls: &[(&str, i64, Ends)]) {
        let folder = self.transcripts_of(&self.repo());
        self.file_in(
            &folder.join(file),
            &self.repo(),
            session,
            by_subagent,
            calls,
        );
    }

    fn transcripts_of(&self, started_in: &Path) -> PathBuf {
        let projects = self.dir.path().join("config/projects");
        projects.join(lane::project_dir_name(started_in))
    }

    fn file_in(
        &self,
        path: &Path,
        cwd: &Path,
        session: &str,
        by_subagent: bool,
        calls: &[(&str, i64, Ends)],
    ) {
        let mut at: jiff::Timestamp = "2026-01-02T03:00:00Z".parse().unwrap();
        let mut text = String::new();
        for (nth, (command, seconds, ends)) in calls.iter().enumerate() {
            let id = format!("toolu_{}_{nth}", path.display());
            let asked = json!({
                "type": "assistant", "sessionId": session, "cwd": cwd,
                "timestamp": at.to_string(), "isSidechain": by_subagent,
                "message": {"content": [
                    {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}}
                ]},
            });
            at += jiff::SignedDuration::from_secs(*seconds);
            let (failed, said, about) = match ends {
                Ends::Well => (false, "ok", json!({"interrupted": false})),
                Ends::Badly => (true, "Exit code 1\nno", json!("Error: Exit code 1")),
                Ends::AtTheLimit => (
                    true,
                    "Exit code 143\nCommand timed out after 10m 0s",
                    json!("Error: Exit code 143"),
                ),
                Ends::InTheBackground => (false, "", json!({"backgroundTaskId": "b1"})),
            };
            let answered = json!({
                "type": "user", "sessionId": session, "timestamp": at.to_string(),
                "message": {"content": [
                    {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
                ]},
                "toolUseResult": about,
            });
            text.push_str(&format!("{asked}\n{answered}\n"));
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn in_three_sessions(command: &str) -> World {
        let mut world = World::new();
        world.typed_in_three_sessions(command);
        world
    }

    fn typed_in_three_sessions(&mut self, command: &str) {
        for seconds in [60, 70, 90] {
            self.session(&[(command, seconds, Ends::Well)]);
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command =
            command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env_remove("WF_STATE_DIR");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    }

    fn report(&self) -> Value {
        let output = self.run(&["--json", "report", "heavy-commands"]);
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn text(&self) -> String {
        String::from_utf8(self.run(&["report", "heavy-commands"]).stdout).unwrap()
    }
}

fn only(report: &Value) -> &Value {
    let commands = report["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 1, "{report}");
    &commands[0]
}

fn lines(report: &Value) -> &str {
    only(report)["declare"].as_str().unwrap()
}

fn shapes(report: &Value) -> Vec<&str> {
    let commands = report["commands"].as_array().unwrap();
    commands
        .iter()
        .map(|command| command["shape"].as_str().unwrap())
        .collect()
}

#[test]
fn a_command_piped_into_a_filter_in_three_sessions_gives_one_job_without_the_pipe() {
    let world = World::in_three_sessions("cargo test 2>&1 | tail -20");
    let report = world.report();
    let found = only(&report);
    assert_eq!(found["shape"], "cargo test");
    assert_eq!((&found["sessions"], &found["runs"]), (&json!(3), &json!(3)));
    assert_eq!(
        (&found["usual_ms"], &found["longest_ms"]),
        (&json!(70_000), &json!(90_000))
    );
    assert_eq!(
        lines(&report),
        r#".operator_job(wf::Run {
    // The memory is not known, as wf has recorded no run of this as a job. This measures it:
    // wf job run -- cargo test
    name: String::from("cargo_test"),
    command: ["cargo", "test"].map(String::from).to_vec(),
    time_limit: wf::SignedDuration::from_mins(5),
    memory_max: None,
    memory_needed: None,
    slots: Vec::new(),
})
"#
    );
    let text = world.text();
    assert!(text.contains(lines(&report).trim_end()), "{text}");
    assert!(
        text.contains("3 sessions, 3 runs, 3 good, usually 1m 10s, at longest 1m 30s"),
        "{text}"
    );
    assert!(!world.state_dir().exists());
}

#[test]
fn two_sessions_are_too_few_and_a_subagent_or_a_resumed_copy_is_no_session_of_its_own() {
    let mut world = World::new();
    let slow = [("make all", 60, Ends::Well)];
    world.session(&slow);
    world.session(&slow);
    world.session(&[("make all", 20, Ends::Well)]);
    world.file("agent-1.jsonl", "session-1", true, &slow);
    let folder = world
        .dir
        .path()
        .join("config/projects")
        .join(lane::project_dir_name(&world.repo()));
    std::fs::copy(
        folder.join("session-2.jsonl"),
        folder.join("session-2-resumed.jsonl"),
    )
    .unwrap();
    assert_eq!(shapes(&world.report()), Vec::<&str>::new());
    world.session(&slow);
    let report = world.report();
    assert_eq!(only(&report)["sessions"], 3);
    assert_eq!(only(&report)["runs"], 4);
}

#[test]
fn a_run_cut_off_at_the_shells_limit_or_failed_sets_neither_the_usual_nor_the_longest_time() {
    let mut world = World::new();
    world.session(&[
        ("make all", 600, Ends::AtTheLimit),
        ("make all", 500, Ends::InTheBackground),
    ]);
    world.session(&[("timeout 300 make all | tail", 300, Ends::Well)]);
    world.session(&[
        ("make all", 400, Ends::Badly),
        ("make all", 40, Ends::Well),
        ("make all", 90_000, Ends::Well),
    ]);
    let report = world.report();
    let found = only(&report);
    assert_eq!(
        (&found["runs"], &found["good_runs"]),
        (&json!(5), &json!(1))
    );
    assert_eq!(
        (&found["usual_ms"], &found["longest_ms"]),
        (&json!(40_000), &json!(40_000))
    );
    assert!(lines(&report).contains("from_mins(2)"), "{report}");
}

#[test]
fn a_command_with_no_good_run_gets_no_guessed_limit_but_what_measures_it() {
    let mut world = World::new();
    for _ in 0..3 {
        world.session(&[("make all", 600, Ends::AtTheLimit)]);
    }
    let report = world.report();
    assert_eq!(only(&report)["declare"], Value::Null);
    let text = world.text();
    assert!(!text.contains("operator_job"), "{text}");
    assert!(
        text.contains("measure it with: wf job run -- make all"),
        "{text}"
    );
}

#[test]
fn what_is_a_job_or_check_already_and_what_only_sleeps_is_left_out() {
    let mut world = World::new();
    for typed in [
        "make lint 2>&1 | tail -3",
        "cd web && npm run sweep",
        "sleep 45",
        "sleep 45; tail -3 log",
        "wf job run -- make all",
        "make kept",
    ] {
        world.typed_in_three_sessions(typed);
    }
    assert_eq!(world.report()["commands"].as_array().unwrap().len(), 3);
    std::fs::write(
        world.repo().join("wf.toml"),
        "format = 1\n\n[check.lint]\ncommand = \"make lint\"\ntime = \"5m\"\n\n[job.sweep]\ncommand = [\"sh\", \"-c\", \"cd web && npm run sweep\"]\ntime = \"5m\"\n",
    )
    .unwrap();
    assert_eq!(shapes(&world.report()), ["make kept"]);
}

#[test]
fn a_secret_and_a_path_in_a_home_folder_are_not_printed_and_the_lines_say_so() {
    let typed =
        format!("deploy --token {TOKEN} --key=/home/ada/.ssh/id --to ~/out --dry-run | tail -1");
    let world = World::in_three_sessions(&typed);
    let report = world.report();
    let lines = lines(&report);
    assert!(
        lines.contains(
            r#"command: ["deploy", "--token", "LEFT_OUT", "LEFT_OUT", "--to", "LEFT_OUT", "--dry-run"]"#
        ),
        "{lines}"
    );
    assert!(
        lines.contains("// 3 arguments left out, written as LEFT_OUT"),
        "{lines}"
    );
    for shown in [report.to_string(), world.text()] {
        for private in [TOKEN, "ada", "~/out"] {
            assert!(!shown.contains(private), "{private}: {shown}");
        }
    }
}

#[test]
fn a_shape_gives_the_command_most_sessions_typed_and_names_the_others() {
    let mut world = World::new();
    for typed in [
        "npm run test",
        "npm run test",
        "npm run build",
        "npm run test",
    ] {
        world.session(&[(typed, 30, Ends::Well)]);
    }
    let report = world.report();
    let found = only(&report);
    assert_eq!(found["command"], "npm run test");
    assert_eq!(found["sessions"], 4);
    assert_eq!(
        found["others_of_this_shape"],
        json!([{"command": "npm run build", "sessions": 1}])
    );
}

#[test]
fn a_slow_call_that_is_no_single_command_is_counted_and_not_guessed_at() {
    let world = World::in_three_sessions("for a in x y; do make $a; done");
    let report = world.report();
    assert_eq!(report["commands"], json!([]));
    assert_eq!(report["not_read_as_one_command"], 3);
    let text = world.text();
    assert!(text.contains("not listed: 3 calls"), "{text}");
}

#[test]
fn a_call_in_a_folder_since_removed_is_placed_by_where_its_session_started_or_not_read() {
    let world = World::new();
    let gone = world.repo().with_file_name("gone");
    let unnamed = world.dir.path().join("unnamed");
    let started_in_gone = world.transcripts_of(&gone);
    let slow = [("npm test", 60, Ends::Well)];
    let written = |folder: &Path, cwd: &Path| {
        for nth in 1..=3 {
            let session = format!("{}-{nth}", cwd.file_name().unwrap().display());
            let path = folder.join(format!("{session}.jsonl"));
            world.file_in(&path, cwd, &session, false, &slow);
        }
    };
    let report = |folder: &Path| {
        let folder = folder.to_str().unwrap();
        let args = [
            "--json",
            "report",
            "heavy-commands",
            "--transcripts",
            folder,
        ];
        serde_json::from_slice::<Value>(&world.run(&args).stdout).unwrap()
    };

    written(&started_in_gone, &gone.join("web"));
    let below = report(&started_in_gone);
    assert_eq!(only(&below)["command"], "sh -c 'cd ./web && npm test'");
    written(&started_in_gone, &gone);
    let both = report(&started_in_gone);
    assert_eq!(shapes(&both), ["cd web && npm test", "npm test"]);
    assert_eq!(both["commands"][1]["sessions"], 3, "{both}");

    written(&unnamed, &gone.join("web"));
    let of_the_repo = world.transcripts_of(&world.repo());
    written(&of_the_repo, &world.repo().join("removed"));
    for folder in [&unnamed, &of_the_repo] {
        let unknown = report(folder);
        assert_eq!(unknown["commands"], json!([]), "{unknown}");
        assert_eq!(unknown["not_read_as_one_command"], 3, "{unknown}");
    }
}

#[test]
fn the_memory_is_the_highest_peak_recorded_for_the_same_command_as_a_job() {
    let mut world = World::new();
    world.typed_in_three_sessions("touch made 2>&1 | tail -3");
    let stand_in = StandIn::install(world.dir.path().join("stand-in")).unwrap();
    let path = std::env::var("PATH").unwrap();
    for command in [
        &["touch", "made"][..],
        &["sh", "-c", "touch made | tail"],
        &["touch", "another"],
    ] {
        let ran = world
            .command(&[&["job", "run", "--"], command].concat())
            .env("PATH", format!("{}:{path}", stand_in.dir().display()))
            .env(RUNTIME_DIR_ENV, stand_in.runtime_dir())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    let state = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    for (job, held_mib, with_files_mib) in [(1, 100, 900), (2, 300, 800), (3, 5000, 5000)] {
        let changed = state
            .execute(
                "UPDATE job SET ending = json_set(ending, '$.memory_held_peak', ?2, '$.memory_peak', ?3) WHERE id = ?1",
                [job, (held_mib << 20) - 5, with_files_mib << 20],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    drop(state);
    let report = world.report();
    assert_eq!(
        only(&report)["memory_peak"],
        json!({"bytes": (300 << 20) - 5, "counts_files": false})
    );
    assert_eq!(only(&report)["measure_with"], Value::Null);
    let lines = lines(&report);
    assert!(lines.contains("memory_needed: Some(300 << 20)"), "{lines}");
    assert!(!lines.contains("//"), "{lines}");
    let state = rusqlite::Connection::open(world.state_dir().join("state.db")).unwrap();
    state.pragma_update(None, "user_version", 1).unwrap();
    drop(state);
    let report = world.report();
    assert!(report["peaks_not_read"].is_string(), "{report}");
    let unread = only(&report)["declare"].as_str().unwrap();
    assert!(
        unread.contains("as what wf recorded could not be read"),
        "{unread}"
    );
}
