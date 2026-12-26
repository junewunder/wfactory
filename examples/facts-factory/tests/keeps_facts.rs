#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const EVER: [&str; 4] = ["facts", "list", "--since", "36500d"];
const COMMANDS_AT_ONCE: usize = 6;

struct World {
    dir: tempfile::TempDir,
}

fn typed(text: &str) -> Value {
    json!({"type": "user", "message": {"content": text}})
}

fn calls(id: &str) -> Value {
    json!({"type": "assistant", "message": {
        "id": id, "model": "a-model", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}}]
    }})
}

fn fails(id: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": "Exit code 1"}
    ]}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [world.at("repo"), world.projects()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "seed"],
        ] {
            let made = Command::new("git")
                .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(world.at("repo"))
                .status()
                .unwrap();
            assert!(made.success());
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn projects(&self) -> PathBuf {
        self.at("claude")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.at("repo")))
    }

    fn transcript(&self, session: &str) -> PathBuf {
        self.projects().join(format!("{session}.jsonl"))
    }

    fn kept(&self, session: &str) -> PathBuf {
        self.at("state")
            .join(facts::SESSION_FACTS.path)
            .join(format!("{session}.json"))
    }

    fn goes_on(&self, session: &str, day: u32, lines: &[Value]) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.transcript(session))
            .unwrap();
        for (second, line) in lines.iter().enumerate() {
            let mut line = line.clone();
            line["uuid"] = json!(format!("{session}-{day}-{second}"));
            line["sessionId"] = json!(session);
            line["entrypoint"] = json!("cli");
            line["cwd"] = json!(self.at("repo"));
            line["timestamp"] = json!(format!("2026-01-{day:02}T00:00:{second:02}Z"));
            writeln!(file, "{line}").unwrap();
        }
    }

    fn command(&self, state: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("WF_STATE_DIR", self.at(state))
            .env(lane::CONFIG_DIR_VAR, self.at("claude"));
        command
    }

    fn prints(&self, state: &str, args: &[&str]) -> String {
        let output = self.command(state, args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn lists_in(&self, state: &str) -> Value {
        let args = [&EVER[..], &["--json"]].concat();
        serde_json::from_str(&self.prints(state, &args)).unwrap()
    }

    fn lists(&self) -> Value {
        self.lists_in("state")
    }

    fn in_words(&self) -> String {
        self.prints("state", &EVER)
    }

    fn made_by_an_earlier_version(&self, session: &str) {
        let path = self.kept(session);
        let mut kept: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        kept["facts"]["derived_as"]["derivation"] = json!(0);
        kept["facts"]["calls"] = json!(99);
        std::fs::write(path, kept.to_string()).unwrap();
    }
}

fn kept_facts_in(listed: &Value) -> Value {
    let mut sessions = listed["sessions"].clone();
    for facts in sessions.as_array_mut().unwrap() {
        facts.as_object_mut().unwrap().remove("for_the_person");
    }
    sessions
}

fn facts_of<'l>(listed: &'l Value, session: &str) -> &'l Value {
    let sessions = listed["sessions"].as_array().unwrap();
    sessions
        .iter()
        .find(|facts| facts["session"] == session)
        .unwrap_or_else(|| panic!("no {session} in {listed}"))
}

fn opened(listed: &Value) -> (u64, u64) {
    let transcripts = &listed["transcripts"];
    let count = |name: &str| transcripts[name].as_u64().unwrap();
    (count("read"), count("known"))
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o777
}

#[test]
fn a_second_list_opens_no_transcript_and_one_that_grew_has_the_facts_of_a_fresh_read() {
    let world = World::new();
    world.goes_on("one", 1, &[typed("a secret request"), calls("c1")]);
    world.goes_on("two", 1, &[typed("begin")]);
    let first = world.lists();
    assert_eq!(opened(&first), (2, 2));
    assert_eq!(facts_of(&first, "one")["failed_calls"], 0);
    let kept = std::fs::read_to_string(world.kept("one")).unwrap();
    assert!(!kept.contains("secret request"), "{kept}");
    assert_eq!(mode(&world.kept("one")), 0o600);
    assert_eq!(mode(world.kept("one").parent().unwrap()), 0o700);

    for session in ["one", "two"] {
        std::fs::set_permissions(world.transcript(session), Permissions::from_mode(0o000)).unwrap();
    }
    let second = world.lists();
    assert_eq!(opened(&second), (0, 2));
    assert_eq!(kept_facts_in(&second), kept_facts_in(&first));
    for facts in second["sessions"].as_array().unwrap() {
        assert_eq!(facts["for_the_person"]["reason"], "changes_not_read");
    }
    let words = world.in_words();
    assert!(words.contains("opened 0 of 2 transcripts"), "{words}");
    for session in ["one", "two"] {
        std::fs::set_permissions(world.transcript(session), Permissions::from_mode(0o600)).unwrap();
    }

    world.goes_on("one", 2, &[fails("c1"), calls("c2")]);
    let third = world.lists();
    assert_eq!(opened(&third), (1, 2));
    assert_eq!(facts_of(&third, "one")["failed_calls"], 1);
    assert_eq!(third["sessions"], world.lists_in("fresh")["sessions"]);
}

#[test]
fn a_deleted_transcript_keeps_its_facts_marked_and_a_replaced_one_is_read_anew() {
    let world = World::new();
    for session in ["deleted", "replaced"] {
        world.goes_on(session, 1, &[typed("begin"), calls("c1"), calls("c2")]);
    }
    world.lists();
    std::fs::remove_file(world.transcript("deleted")).unwrap();
    std::fs::remove_file(world.transcript("replaced")).unwrap();
    world.goes_on("replaced", 2, &[typed("anew"), calls("c1")]);

    let listed = world.lists();

    assert_eq!(opened(&listed), (1, 1));
    let (deleted, replaced) = (facts_of(&listed, "deleted"), facts_of(&listed, "replaced"));
    assert_eq!(
        (&deleted["calls"], &deleted["read_from"]),
        (&json!(2), &json!("deleted_transcript"))
    );
    assert_eq!(
        (&replaced["calls"], &replaced["read_from"]),
        (&json!(1), &json!("transcript"))
    );
    let shown = world.prints("state", &["facts", "show", "deleted"]);
    for words in [shown, world.in_words()] {
        assert!(words.contains("can no longer be checked"), "{words}");
    }
}

#[test]
fn facts_of_an_earlier_version_are_derived_again_or_said_to_be_of_it_when_the_transcript_is_gone() {
    let world = World::new();
    for session in ["there", "deleted"] {
        world.goes_on(session, 1, &[typed("begin"), calls("c1")]);
    }
    assert_eq!(world.lists()["derived_another_way"], 0);
    assert!(!world.in_words().contains("derived another way"));
    for session in ["there", "deleted"] {
        world.made_by_an_earlier_version(session);
    }
    std::fs::remove_file(world.transcript("deleted")).unwrap();

    let listed = world.lists();

    assert_eq!(opened(&listed), (1, 1));
    let (there, deleted) = (facts_of(&listed, "there"), facts_of(&listed, "deleted"));
    assert_eq!(
        (&there["calls"], &deleted["calls"]),
        (&json!(1), &json!(99))
    );
    assert_eq!(deleted["derived_as"]["derivation"], 0);
    assert_ne!(there["derived_as"], deleted["derived_as"]);
    assert_eq!(listed["derived_another_way"], 1);
    let shown = world.prints("state", &["facts", "show", "deleted"]);
    let harness = world.prints("state", &["facts", "harness", "--since", "36500d"]);
    for words in [world.in_words(), shown, harness] {
        assert!(words.contains("derived another way"), "{words}");
    }
}

#[test]
fn commands_at_once_leave_whole_files() {
    let world = World::new();
    let sessions: Vec<String> = (0..10).map(|n| format!("session-{n}")).collect();
    for session in &sessions {
        world.goes_on(session, 1, &[typed("begin"), calls("c1")]);
    }
    let running: Vec<_> = (0..COMMANDS_AT_ONCE)
        .map(|_| {
            let mut command = world.command("state", &EVER);
            command.stdout(Stdio::null()).spawn().unwrap()
        })
        .collect();
    for mut command in running {
        assert!(command.wait().unwrap().success());
    }
    let folder = world.kept("any");
    let files = std::fs::read_dir(folder.parent().unwrap()).unwrap();
    assert_eq!(files.count(), sessions.len(), "no partial file is left");
    let listed = world.lists();
    assert_eq!(opened(&listed), (0, 10));
    assert_eq!(listed["sessions"], world.lists_in("fresh")["sessions"]);
}

#[test]
fn a_forgotten_session_stays_deleted_with_its_transcript_there_or_gone() {
    let world = World::new();
    for session in ["there", "deleted", "other"] {
        world.goes_on(session, 1, &[typed("begin")]);
    }
    world.lists();
    std::fs::remove_file(world.transcript("deleted")).unwrap();

    for session in ["there", "deleted"] {
        world.prints("state", &["facts", "forget", "--session", session]);
    }

    let listed = world.lists();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1, "{listed}");
    facts_of(&listed, "other");
    for session in ["there", "deleted"] {
        assert!(!world.kept(session).exists(), "{session}");
    }
}
