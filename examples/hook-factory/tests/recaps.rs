#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{StandIn, command_in_world, until};

const SESSION: &str = "0a1b-one";
const KEEPS_WHAT_IT_IS_ASKED: &str =
    "#!/bin/sh\nfor word in \"$@\"; do printf '%s\\0' \"$word\"; done > \"$ASKED_FOR\"\n";

struct World {
    dir: tempfile::TempDir,
    stand_in: StandIn,
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o777
}

fn line(second: u32, kind: &str, message: &Value, folder: &Path) -> String {
    let line = json!({
        "type": kind, "uuid": format!("line-{second}"), "sessionId": SESSION,
        "timestamp": format!("2026-01-01T00:00:{second:02}Z"), "entrypoint": "cli",
        "cwd": folder, "message": message,
    });
    format!("{line}\n")
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let stand_in = StandIn::install(dir.path().join("services")).unwrap();
        let world = World { dir, stand_in };
        std::fs::create_dir(world.at("repo")).unwrap();
        std::fs::create_dir(world.at("bin")).unwrap();
        os::write_program(world.at("bin/systemd-run"), KEEPS_WHAT_IT_IS_ASKED).unwrap();
        std::fs::create_dir_all(world.projects()).unwrap();
        let git = command_in_world("git", world.dir.path())
            .args(["init", "-q"])
            .current_dir(world.at("repo"))
            .status();
        assert!(git.unwrap().success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn projects(&self) -> PathBuf {
        self.at("config").join("projects").join("a-project")
    }

    fn kept(&self) -> PathBuf {
        self.at("state/recaps")
            .join(format!("claude-code.{SESSION}.json"))
    }

    fn types(&self, second: u32, text: &str) {
        let line = line(second, "user", &json!({"content": text}), &self.at("repo"));
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.projects().join(format!("{SESSION}.jsonl")))
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let path = format!("{}:{path}", self.stand_in.dir().display());
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("ASKED_FOR", self.at("asked-for"))
            .env(test_services::RUNTIME_DIR_ENV, self.stand_in.runtime_dir())
            .env("HOOK_RECAPS", "1")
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

    fn hook(&self, event: &str, set: impl Fn(&mut Command)) {
        let input = json!({
            "session_id": SESSION,
            "cwd": self.at("repo"),
            "hook_event_name": event,
            "source": "startup",
            "prompt": "go on",
        });
        let mut command = self.command(&["hook", "claude-code"]);
        set(&mut command);
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert_eq!(
            self.logged("'hook.failed', 'hook.panicked', 'hook.over_time'"),
            0
        );
    }

    fn stops(&self) {
        self.hook("Stop", |_| {});
        let asked = std::fs::read_to_string(self.at("asked-for")).unwrap();
        let started = command_in_world(self.stand_in.systemd_run(), self.dir.path())
            .args(asked.split_terminator('\0'))
            .env(test_services::RUNTIME_DIR_ENV, self.stand_in.runtime_dir())
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    }

    fn logged(&self, names: &str) -> i64 {
        let log = self.at("state/log.db");
        if !log.exists() {
            return 0;
        }
        let count = format!("SELECT count(*) FROM event WHERE name IN ({names})");
        rusqlite::Connection::open(log)
            .unwrap()
            .query_row(&count, [], |row| row.get(0))
            .unwrap_or(0)
    }

    fn sessions(&self, args: &[&str]) -> Output {
        let args = [&["sessions"], args].concat();
        self.command(&args).output().unwrap()
    }

    fn shown(&self) -> String {
        let output = self.sessions(&["show", SESSION]);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

#[test]
fn a_session_killed_after_a_stop_leaves_the_recap_of_that_stop_for_its_owner_alone() {
    let world = World::new();
    world.types(1, "greet the reader");
    world.stops();
    until("the recap is written", || world.kept().exists());
    until("its writing is logged", || {
        world.logged("'recap.written'") == 1
    });
    world.types(2, "then the session was killed");

    let shown = world.shown();
    assert!(shown.contains("Written after its stop"), "{shown}");
    assert!(shown.contains("- greet the reader"), "{shown}");
    assert!(!shown.contains("killed"), "{shown}");
    assert_eq!(mode(&world.kept()), 0o600);
    assert_eq!(mode(world.kept().parent().unwrap()), 0o700);

    world.stops();
    until("the next stop replaces it", || {
        world.shown().contains("- then the session was killed")
    });
}

#[test]
fn a_session_from_before_gets_its_recap_from_its_transcript_and_nothing_is_kept() {
    let world = World::new();
    world.types(1, "greet the reader");
    let shown = world.shown();
    assert!(shown.contains("Made from its transcript"), "{shown}");
    assert!(shown.contains("- greet the reader"), "{shown}");
    let folder = world.at("repo").display().to_string();
    assert!(shown.contains(&folder), "{shown}");
    assert!(!world.kept().exists());

    let unknown = world.sessions(&["show", "nobody"]);
    assert!(!unknown.status.success());
    let why = String::from_utf8(unknown.stderr).unwrap();
    assert!(why.contains("facts list"), "{why}");
}

#[test]
fn a_question_put_by_a_subagent_is_found_in_its_own_transcript() {
    let world = World::new();
    world.types(1, "greet the reader");
    let folder = world.projects().join(SESSION).join("subagents");
    std::fs::create_dir_all(&folder).unwrap();
    let put = json!({"id": "r", "stop_reason": "tool_use", "content": [{
        "type": "tool_use", "id": "its-call", "name": "AskUserQuestion",
        "input": {"questions": [{"question": "Which colour?", "options": [{"label": "Blue"}]}]},
    }]});
    let given = json!({"content": [{
        "type": "tool_result", "tool_use_id": "its-call",
        "content": "Your questions have been answered: \"Which colour?\"=\"Blue\". You can now continue",
    }]});
    let repo = world.at("repo");
    let lines = line(2, "assistant", &put, &repo) + &line(3, "user", &given, &repo);
    std::fs::write(folder.join("agent-a1b2.jsonl"), lines).unwrap();
    let about = json!({"agentType": "Explore"}).to_string();
    std::fs::write(folder.join("agent-a1b2.meta.json"), about).unwrap();
    let shown = world.shown();
    assert!(shown.contains("by the subagent Explore (a1b2)"), "{shown}");
    assert!(shown.contains("- chose: Blue"), "{shown}");

    std::fs::write(folder.join("agent-c3d4.jsonl"), "broken\n").unwrap();
    let shown = world.shown();
    assert!(
        shown.contains("whether a subagent put more questions"),
        "{shown}"
    );
}

#[test]
fn a_recap_kept_before_questions_were_takes_them_from_the_transcript_while_it_is_there() {
    let world = World::new();
    world.types(1, "greet the reader");
    let put = json!({"id": "r", "stop_reason": "tool_use", "content": [
        {"type": "tool_use", "id": "asks", "name": "AskUserQuestion",
            "input": {"questions": [{"question": "Which colour?", "options": [{"label": "Blue"}]}]}},
        {"type": "tool_use", "id": "pushes", "name": "Bash", "input": {"command": "git push"}},
    ]});
    let given = json!({"content": [
        {"type": "tool_result", "tool_use_id": "asks",
            "content": "Your questions have been answered: \"Which colour?\"=\"Blue\". You can now continue"},
        {"type": "tool_result", "tool_use_id": "pushes", "is_error": true,
            "content": "The user doesn't want to proceed with this tool use. To tell you how to proceed, the user said:\nnot yet"},
    ]});
    let repo = world.at("repo");
    let lines = line(2, "assistant", &put, &repo) + &line(3, "user", &given, &repo);
    let transcript = world.projects().join(format!("{SESSION}.jsonl"));
    let typed = std::fs::read_to_string(&transcript).unwrap();
    std::fs::write(&transcript, typed + &lines).unwrap();
    assert!(world.sessions(&["write", SESSION]).status.success());
    let mut old: Value = serde_json::from_slice(&std::fs::read(world.kept()).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("exchanges").unwrap();
    std::fs::write(world.kept(), old.to_string()).unwrap();

    let shown = world.shown();
    for told in [
        "Written after its stop",
        "- chose: Blue",
        "- saying: not yet",
    ] {
        assert!(shown.contains(told), "{shown}");
    }

    std::fs::remove_file(&transcript).unwrap();
    let shown = world.shown();
    assert!(shown.contains("calls they refused: not known"), "{shown}");
    assert!(shown.contains("- greet the reader"), "{shown}");
}

#[test]
fn a_recap_is_never_written_over_by_one_that_began_earlier() {
    let world = World::new();
    world.types(1, "greet the reader");
    assert!(world.sessions(&["write", SESSION]).status.success());
    let mut later: Value = serde_json::from_slice(&std::fs::read(world.kept()).unwrap()).unwrap();
    later["written_at"] = json!("2999-01-01T00:00:00Z");
    std::fs::write(world.kept(), later.to_string()).unwrap();
    assert!(world.sessions(&["write", SESSION]).status.success());
    let kept: Value = serde_json::from_slice(&std::fs::read(world.kept()).unwrap()).unwrap();
    assert_eq!(kept, later);
}

#[test]
fn a_recap_that_could_not_be_written_is_logged_with_its_session() {
    let no_transcript = World::new();
    let no_folder = World::new();
    no_folder.types(1, "greet the reader");
    std::fs::create_dir_all(no_folder.at("state")).unwrap();
    std::fs::write(no_folder.at("state/recaps"), "in the way").unwrap();
    for (world, why) in [
        (no_transcript, "no transcript of the session was found"),
        (no_folder, "cannot create"),
    ] {
        assert!(!world.sessions(&["write", SESSION]).status.success());
        let logged: Vec<(String, String, String)> = rusqlite::Connection::open(world.at("state/log.db"))
            .unwrap()
            .prepare("SELECT event.level, event.fields, span.fields FROM event JOIN span ON span.id = event.span WHERE event.name = 'recap.not_written' AND span.name = 'recap'")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let [(level, event, span)] = logged.as_slice() else {
            panic!("{logged:?}");
        };
        assert_eq!(level, "ERROR");
        assert!(event.contains(why), "{event}");
        let span: Value = serde_json::from_str(span).unwrap();
        assert_eq!(span, json!({"app": "claude-code", "session": SESSION}));
    }
}

#[test]
fn a_session_of_a_lane_starts_no_recap() {
    let world = World::new();
    world.types(1, "greet the reader");
    world.hook("Stop", |command| {
        command
            .env("WF_UNIT", "1")
            .env("WF_ATTEMPT", "1")
            .env("WF_EFFECT", "1");
    });
    assert!(!world.at("asked-for").exists());
}

#[test]
fn only_a_stop_and_the_end_of_a_session_open_the_state_for_its_recap() {
    let world = World::new();
    world.types(1, "greet the reader");
    let opens = |event: &str| {
        for file in ["log.db", "log.db-wal", "log.db-shm"] {
            let _ = std::fs::remove_file(world.at("state").join(file));
        }
        world.hook(event, |_| {});
        world.at("state/log.db").exists()
    };
    world.hook("SessionStart", |_| {});
    assert!(!opens("UserPromptSubmit"));
    assert!(opens("Stop"));
    assert!(!opens("UserPromptSubmit"));
    assert!(opens("SessionEnd"));
}
