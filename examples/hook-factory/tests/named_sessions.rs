#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const THIS: &str = "0a1b2c3d-0000-4000-8000-00000000000f";
const ONE: &str = "0a1b2c3d-0000-4000-8000-000000000001";
const TWO: &str = "0a1b2c3d-0000-4000-8000-000000000002";
const THREE: &str = "0a1b2c3d-0000-4000-8000-000000000003";
const CHAT: &str = "0a1b2c3d-0000-4000-8000-0000000000c1";
const OTHER_CHAT: &str = "0a1b2c3d-0000-4000-8000-0000000000c2";
const THIRD_CHAT: &str = "mcp:0a1b2c3d-0000-4000-8000-0000000000c3";
const NOT_IN_TIME: &str = "Its recap could not be made in time for this message.";
const HERE: &str = "repo";
const ELSEWHERE: &str = "another-repo";

struct World {
    dir: tempfile::TempDir,
}

fn link(chat: &str) -> String {
    format!("t3-thread://host/0a1b2c3d-0000-4000-8000-0000000000ee/{chat}")
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for repository in [HERE, ELSEWHERE] {
            let made = command_in_world("git", world.dir.path())
                .args(["init", "-q"])
                .arg(world.at(repository))
                .status();
            assert!(made.unwrap().success());
        }
        std::fs::create_dir_all(world.projects()).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn projects(&self) -> PathBuf {
        self.at("config/projects/a-project")
    }

    fn types(&self, session: &str, folder: &str, text: &str) {
        let line = json!({
            "type": "user", "uuid": text, "sessionId": session,
            "timestamp": "2026-01-01T00:00:00Z", "entrypoint": "cli",
            "cwd": self.at(folder), "message": {"content": text},
        });
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.transcript(session))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn chat(&self, chat: &str, sessions: &[&str]) {
        let store = self.at("t3/userdata/statev2.sqlite");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        let store = rusqlite::Connection::open(store).unwrap();
        store
            .execute_batch("CREATE TABLE IF NOT EXISTS orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL, last_run_ordinal INTEGER, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL)")
            .unwrap();
        for (nth, session) in sessions.iter().enumerate() {
            let payload = json!({"nativeThreadRef": {"nativeId": session}});
            store
                .execute(
                    "INSERT INTO orchestration_v2_projection_provider_threads VALUES (?1, ?2, NULL, 'claudeAgent', ?3, '2026-01-01', ?4)",
                    rusqlite::params![format!("{chat} {nth}"), chat, nth as i64, payload.to_string()],
                )
                .unwrap();
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(HERE))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("T3CODE_HOME", self.at("t3"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("CLAUDE_PID", std::process::id().to_string())
            .env("HOOK_RECAPS", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in [
            "HOOK_HANDLERS",
            "T3CODE_THREAD_ID",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn transcript(&self, session: &str) -> PathBuf {
        self.projects().join(format!("{session}.jsonl"))
    }

    fn types_and_never_ends(&self, session: &str) -> std::fs::File {
        let transcript = self.transcript(session);
        let made = Command::new("mkfifo").arg(&transcript).status().unwrap();
        assert!(made.success());
        let held_open = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&transcript)
            .unwrap();
        self.types(session, HERE, "never read to its end");
        held_open
    }

    fn hook(&self, session: &str, event: &str, prompt: &str) -> Option<String> {
        self.hook_within("60000", session, event, prompt)
    }

    fn hook_within(
        &self,
        limit_ms: &str,
        session: &str,
        event: &str,
        prompt: &str,
    ) -> Option<String> {
        let input = json!({
            "session_id": session, "cwd": self.at(HERE),
            "hook_event_name": event, "source": "startup", "prompt": prompt,
        });
        let mut command = self.command(&["hook", "claude-code"]);
        let mut child = command.env("HOOK_LIMIT_MS", limit_ms).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && !String::from_utf8_lossy(&output.stderr).contains("hook."),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return None;
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let told = answer["hookSpecificOutput"]["additionalContext"].as_str();
        Some(told.unwrap().to_owned())
    }

    fn told(&self, prompt: &str) -> Option<String> {
        self.hook(THIS, "UserPromptSubmit", prompt)
    }

    fn write_recap(&self, session: &str) {
        let written = self.command(&["sessions", "write", session]).output();
        assert!(written.unwrap().status.success());
    }
}

fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files_below(&path)),
            false => found.push(path),
        }
    }
    found
}

#[test]
fn a_link_to_a_chat_brings_the_recap_of_its_last_session_and_the_command_for_more() {
    let world = World::new();
    world.chat(CHAT, &[ONE, TWO, THREE]);
    for (session, text) in [(ONE, "fold"), (TWO, "staple"), (THREE, "bind the paper")] {
        world.types(session, HERE, text);
    }
    let told = world.told(&format!("Go on from {}", link(CHAT))).unwrap();
    for part in [
        format!("Session {THREE}, the last in the chat {CHAT}, which had 2 earlier ones."),
        String::from("- bind the paper"),
        format!("sessions show {THREE}"),
    ] {
        assert!(told.contains(&part), "no {part} in: {told}");
    }
    assert!(!told.contains("staple"), "{told}");
}

#[test]
fn a_chat_attached_to_the_message_is_a_link_to_it() {
    let world = World::new();
    world.chat(CHAT, &[ONE]);
    world.types(ONE, ELSEWHERE, "fold the paper");
    let told = world
        .told(&format!("Go on.\n\n<contexts version=\"1\">\n<context kind=\"thread\" id=\"thread_{CHAT}\">\ntitle: Fold\nthreadId: {CHAT}\n</context>\n</contexts>"))
        .unwrap();
    assert!(told.contains("which had no earlier one"), "{told}");
    assert!(told.contains("outside this repository"), "{told}");
}

#[test]
fn three_links_bring_three_shortened_recaps_within_one_limit() {
    let world = World::new();
    let chats = [(CHAT, ONE), (OTHER_CHAT, TWO), (THIRD_CHAT, THREE)];
    for (chat, session) in chats {
        world.chat(chat, &[session]);
        for nth in 0..10 {
            let text = format!("{nth} of {session}: {}", "fold the paper ".repeat(20));
            world.types(session, HERE, &text);
        }
        world.write_recap(session);
    }
    let whole = world.command(&["sessions", "show", ONE]).output().unwrap();
    let links = chats.map(|(chat, _)| link(chat)).join(" and ");
    let told = world.told(&links).unwrap();
    assert!(told.chars().count() <= recaps::LONGEST_TOLD, "{told}");
    assert!(whole.stdout.len() * chats.len() > recaps::LONGEST_TOLD);
    for (_, session) in chats {
        assert!(told.contains(&format!("- 0 of {session}")), "{told}");
        assert!(told.contains(&format!("sessions show {session}")), "{told}");
    }
    assert_eq!(
        told.matches("not shown here").count(),
        chats.len(),
        "{told}"
    );
}

#[test]
fn a_message_that_names_very_many_sessions_stays_within_the_limit_and_counts_the_rest() {
    let world = World::new();
    let named: Vec<String> = (0..12)
        .map(|nth| format!("0a1b2c3d-0000-4000-8000-0000000001{nth:02}"))
        .collect();
    for session in &named {
        world.types(session, HERE, &"fold the paper ".repeat(20));
        world.write_recap(session);
    }
    let told = world.told(&named.join(" ")).unwrap();
    assert!(told.chars().count() <= recaps::LONGEST_TOLD, "{told}");
    assert!(told.contains("names 2 more sessions"), "{told}");
    assert_eq!(told.matches("The whole recap: ").count(), 10, "{told}");
}

fn numbered(nth: usize) -> String {
    format!("0a1b2c3d-0000-4000-8000-0000000002{nth:02}")
}

#[test]
fn sessions_told_of_before_take_no_place_from_one_that_is_new() {
    for has_a_kept_recap in [true, false] {
        let world = World::new();
        let named: Vec<String> = (0..12).map(numbered).collect();
        for session in &named {
            world.types(session, HERE, &format!("fold {session}"));
            if has_a_kept_recap {
                world.write_recap(session);
            }
        }
        let first = world.told(&named[..10].join(" ")).unwrap();
        assert_eq!(first.matches("- fold ").count(), 10, "{first}");
        let then = world.told(&named[..11].join(" ")).unwrap();
        assert!(then.contains(&format!("- fold {}", named[10])), "{then}");
        assert_eq!(then.matches("- fold ").count(), 1, "{then}");
        assert!(!then.contains("The message names"), "{then}");
        let last = world.told(&named.join(" ")).unwrap();
        assert!(last.contains(&format!("- fold {}", named[11])), "{last}");
        assert_eq!(world.told(&named.join(" ")), None);
    }
}

#[test]
fn a_session_a_person_points_at_comes_before_those_in_a_log_pasted_above_it() {
    let world = World::new();
    let mut log = String::from("```\n");
    for session in (0..10).map(numbered) {
        world.types(&session, HERE, "staple it");
        log.push_str(&format!("INFO opened {session}\n"));
    }
    world.chat(CHAT, &[ONE]);
    world.types(ONE, HERE, "fold the paper");
    let told = world
        .told(&format!("{log}```\n\nGo on from {}", link(CHAT)))
        .unwrap();
    assert!(told.contains("- fold the paper"), "{told}");
    assert_eq!(told.matches("- staple it").count(), 9, "{told}");
    assert!(told.contains("names 1 more session,"), "{told}");
}

#[test]
fn a_transcript_that_cannot_be_read_takes_no_recap_from_the_others() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    std::fs::create_dir(world.transcript(TWO)).unwrap();
    std::os::unix::fs::symlink(world.at("removed"), world.transcript(THREE)).unwrap();
    let told = world.told(&format!("{TWO} {THREE} {ONE}")).unwrap();
    assert!(told.contains("- fold the paper"), "{told}");
    for unread in [TWO, THREE] {
        let said = format!("Session {unread}. Its transcript could not be read");
        assert!(told.contains(&said), "{told}");
    }
    let log = format!("```\nINFO opened {TWO}\n```");
    assert_eq!(world.hook(ONE, "UserPromptSubmit", &log), None);
}

#[test]
fn a_recap_that_cannot_be_made_is_said_once_and_told_when_it_can() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    let note = world.at(&format!("state/together/notes/claude-code.{ONE}.json"));
    std::fs::create_dir_all(note.parent().unwrap()).unwrap();
    std::fs::write(&note, "no note").unwrap();
    let told = world.told(ONE).unwrap();
    assert!(told.contains(NOT_IN_TIME), "{told}");
    assert!(told.contains(&format!("sessions show {ONE}")), "{told}");
    assert_eq!(world.told(&format!("As in {ONE}")), None);
    std::fs::remove_file(&note).unwrap();
    let told = world.told(ONE).unwrap();
    assert!(told.contains("- fold the paper"), "{told}");
    std::fs::write(&note, "no note").unwrap();
    assert_eq!(world.told(ONE), None);
}

#[test]
fn a_recap_that_takes_too_long_leaves_time_to_answer_within_the_limit_of_the_factory() {
    for _ in 0..20 {
        let world = World::new();
        let _held_open = world.types_and_never_ends(ONE);
        let told = world.hook_within("1000", THIS, "UserPromptSubmit", ONE);
        if let Some(told) = told {
            assert!(told.contains(NOT_IN_TIME), "{told}");
            assert!(told.contains(&format!("sessions show {ONE}")), "{told}");
            return;
        }
    }
    panic!("a recap that is never made kept the hook from answering within a second");
}

#[test]
fn an_id_in_a_pasted_log_brings_a_recap_only_of_a_session_of_this_repository() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    world.types(TWO, ELSEWHERE, "a secret of another");
    let log =
        |session: &str| format!("Why does it fail?\n\n2026-01-02T03:04:05Z INFO opened {session}");
    assert_eq!(world.told(&log(THREE)), None);
    assert_eq!(world.told(&log(TWO)), None);
    let told = world.told(&log(ONE)).unwrap();
    assert!(told.contains("- fold the paper"), "{told}");
}

#[test]
fn a_session_of_another_repository_is_named_and_its_recap_is_not_shown() {
    let world = World::new();
    world.types(TWO, ELSEWHERE, "a secret of another");
    let told = world.told(&format!("Go on from {TWO}")).unwrap();
    let folder = world.at(ELSEWHERE).display().to_string();
    assert!(told.contains(TWO) && told.contains(&folder), "{told}");
    assert!(!told.contains("secret"), "{told}");

    world.types(THREE, "removed", "a secret of nobody knows whom");
    let told = world.told(&format!("Go on from {THREE}")).unwrap();
    assert!(told.contains("which is gone"), "{told}");
    assert!(!told.contains("secret"), "{told}");
}

#[test]
fn words_that_only_describe_a_session_or_come_from_a_program_bring_nothing() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    world.types(THIS, HERE, "this very session");
    for prompt in [
        String::from("Go on from yesterday's session"),
        String::from("Go on from 0a1b2c3d"),
        format!("Read what {THIS} did"),
        format!("<task-notification>\n{ONE}\n</task-notification>"),
    ] {
        assert_eq!(world.told(&prompt), None, "{prompt}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "writes the recap of an ended session through systemd-run"
)]
fn an_open_session_is_marked_as_still_at_work_until_it_ends() {
    const AT_WORK: &str = "still at work";
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    world.hook(ONE, "SessionStart", "");
    let told = world.told(ONE).unwrap();
    assert!(told.contains(AT_WORK), "{told}");
    world.hook(ONE, "SessionEnd", "");
    world.types(ONE, HERE, "staple it");
    let told = world.told(ONE).unwrap();
    assert!(!told.contains(AT_WORK), "{told}");
}

#[test]
fn the_same_id_brings_its_recap_again_only_when_that_changed() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    world.write_recap(ONE);
    assert!(world.told(ONE).is_some());
    world.write_recap(ONE);
    assert_eq!(world.told(&format!("As in {ONE}")), None);
    world.types(ONE, HERE, "staple it");
    world.write_recap(ONE);
    let told = world.told(ONE).unwrap();
    assert!(told.contains("- staple it"), "{told}");
    let in_another = world.hook(TWO, "UserPromptSubmit", ONE);
    assert!(in_another.is_some());
}

#[test]
fn nothing_keeps_the_text_of_the_prompt() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    assert!(world.told(&format!("marzipan {ONE}")).is_some());
    for file in files_below(&world.at("state")) {
        let kept = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        assert!(!kept.contains("marzipan"), "{}", file.display());
    }
}

#[test]
fn a_chat_store_of_another_shape_still_lets_an_id_bring_its_recap() {
    let world = World::new();
    world.types(ONE, HERE, "fold the paper");
    let store = world.at("t3/userdata/statev2.sqlite");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    rusqlite::Connection::open(store)
        .unwrap()
        .execute_batch("CREATE TABLE renamed (thread_id TEXT)")
        .unwrap();
    assert!(world.told(ONE).unwrap().contains("- fold the paper"));
}

#[test]
fn a_session_seen_here_keeps_its_recap_after_its_work_tree_is_gone() {
    let world = World::new();
    world.types(ONE, "removed", "fold the paper");
    world.hook(ONE, "SessionStart", "");
    let told = world.told(&format!("Go on from {ONE}")).unwrap();
    assert!(told.contains("- fold the paper"), "{told}");
}
