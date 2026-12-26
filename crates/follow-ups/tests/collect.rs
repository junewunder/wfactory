#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use follow_ups::{Collected, FOLDER, MAX_CALLS, RECORDS_FILE, collect};
use serde_json::{Value, json};

struct Session {
    name: &'static str,
    lines: Vec<Value>,
}

impl Session {
    fn new(name: &'static str) -> Session {
        Session {
            name,
            lines: Vec::new(),
        }
    }

    fn line(mut self, kind: &str, fields: Value) -> Session {
        let n = self.lines.len();
        let mut line = json!({
            "type": kind,
            "uuid": format!("{}-{n}", self.name),
            "sessionId": self.name,
            "timestamp": format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60),
            "isSidechain": false,
        });
        let line_fields = line.as_object_mut().unwrap();
        for (name, value) in fields.as_object().unwrap() {
            line_fields.insert(name.clone(), value.clone());
        }
        self.lines.push(line);
        self
    }

    fn user(self, content: Value) -> Session {
        self.line("user", json!({"message": {"content": content}}))
    }

    fn typed(self, text: &str) -> Session {
        self.user(json!(text))
    }

    fn call(self, command: &str) -> Session {
        self.line(
            "assistant",
            json!({"message": {"model": "claude", "content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": command}}
            ]}}),
        )
        .user(json!([{"type": "tool_result", "content": format!("{command} ran")}]))
    }

    fn started(name: &'static str) -> Session {
        Session::new(name).typed("the request").call("ls")
    }
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn holding(sessions: &[Session]) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for session in sessions {
            world.write(session);
        }
        world
    }

    fn transcripts(&self) -> PathBuf {
        self.dir.path().join("projects")
    }

    fn write(&self, session: &Session) {
        let folder = self.transcripts().join("-a-project");
        std::fs::create_dir_all(&folder).unwrap();
        let text: String = session
            .lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        std::fs::write(folder.join(format!("{}.jsonl", session.name)), text).unwrap();
    }

    fn collect(&self) -> Collected {
        collect(&[self.transcripts()], &self.dir.path().join("state")).unwrap()
    }

    fn records_file(&self) -> PathBuf {
        self.dir
            .path()
            .join("state")
            .join(FOLDER)
            .join(RECORDS_FILE)
    }

    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(self.records_file())
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn texts(&self) -> Vec<String> {
        self.records()
            .iter()
            .map(|record| record["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn texts_of(session: Session) -> Vec<String> {
    let world = World::holding(&[session]);
    world.collect();
    world.texts()
}

fn commands_before(record: &Value) -> Vec<&str> {
    record["calls_before"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call["input"]["command"].as_str().unwrap())
        .collect()
}

#[test]
fn a_record_holds_the_session_the_time_the_text_and_the_calls_before() {
    let world = World::holding(&[Session::started("one").typed("use the other file")]);
    world.collect();
    assert_eq!(
        world.records(),
        [json!({
            "id": "one-3",
            "session": "one",
            "at": "2026-01-01T00:00:03Z",
            "unit": null,
            "text": "use the other file",
            "turn_before_interrupted": false,
            "calls_before": [
                {"at": "2026-01-01T00:00:01Z", "tool": "Bash", "input": {"command": "ls"}}
            ],
        })]
    );
}

#[test]
fn only_the_last_calls_before_a_message_are_kept() {
    let commands: Vec<String> = (0..MAX_CALLS + 2).map(|n| format!("call {n}")).collect();
    let session = commands
        .iter()
        .fold(
            Session::new("many").typed("the request"),
            |session, call| session.call(call),
        )
        .typed("stop there")
        .call("a later call");
    let world = World::holding(&[session]);
    world.collect();
    assert_eq!(commands_before(&world.records()[0]), commands[2..]);
}

#[test]
fn a_message_before_the_first_call_is_no_follow_up() {
    let session = Session::new("early")
        .typed("the request")
        .typed("and one more thing")
        .call("ls");
    assert!(texts_of(session).is_empty());
}

#[test]
fn the_first_message_a_person_types_in_a_session_a_program_opened_is_a_follow_up() {
    let session = Session::new("opened")
        .typed(
            "[T3 Code: the agent in T3 thread \"x\" sent this message, not the user.]\n\nbuild it",
        )
        .call("ls")
        .typed("no, use the other module");
    assert_eq!(texts_of(session), ["no, use the other module"]);
}

#[test]
fn a_reply_claude_code_wrote_itself_does_not_end_the_interruption() {
    let interrupted = |name| {
        Session::started(name).user(json!([
            {"type": "text", "text": "[Request interrupted by user for tool use]"}
        ]))
    };
    let own_reply = json!({"message": {"model": "<synthetic>", "content": [
        {"type": "text", "text": "No response requested."}
    ]}});
    let world = World::holding(&[
        interrupted("a").line("assistant", own_reply).typed("no"),
        interrupted("b").call("pwd").typed("fine"),
    ]);
    world.collect();
    let flags: Vec<Value> = world
        .records()
        .iter()
        .map(|record| record["turn_before_interrupted"].clone())
        .collect();
    assert_eq!(flags, [json!(true), json!(false)]);
}

#[test]
fn a_message_sent_while_the_agent_works_is_read_from_its_attachment() {
    let queued = |fields: Value| {
        let mut attachment = json!({"type": "queued_command", "commandMode": "prompt"});
        attachment
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        json!({ "attachment": attachment })
    };
    let session = Session::started("queued")
        .line("attachment", queued(json!({"prompt": "also the docs"})))
        .line(
            "attachment",
            queued(json!({"prompt": [{"type": "text", "text": "and the tests"}]})),
        )
        .line(
            "attachment",
            queued(json!({"prompt": "from a peer", "isMeta": true, "origin": {"kind": "peer"}})),
        )
        .line(
            "attachment",
            queued(json!({"prompt": "a task ended", "commandMode": "task-notification"})),
        )
        .line("attachment", json!({"attachment": {"type": "date"}}));
    assert_eq!(texts_of(session), ["also the docs", "and the tests"]);
}

#[test]
fn the_reason_typed_with_a_refusal_is_a_follow_up_and_a_bare_refusal_is_not() {
    let refused = |rest: &str| {
        json!([{"type": "tool_result", "is_error": true, "content": format!(
            "The user doesn't want to proceed with this tool use. The tool use was rejected. {rest}"
        )}])
    };
    let session = Session::started("refused")
        .user(refused("STOP what you are doing."))
        .user(refused(
            "To tell you how to proceed, the user said:\nnever touch that file",
        ))
        .user(refused(
            "To tell you how to proceed, the user said:\n[From the app, not the user: a chat message closed these questions before their answers were submitted, nothing was refused.]",
        ))
        .user(refused(
            "To tell you how to proceed, the user said:\nThe user wants to clarify these questions.",
        ));
    assert_eq!(texts_of(session), ["never touch that file"]);
}

#[test]
fn a_skill_is_kept_as_it_was_typed() {
    let session = Session::started("skill").typed(
        "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>the last commit</command-args>",
    );
    assert_eq!(texts_of(session), ["/review the last commit"]);
}

#[test]
fn what_a_program_put_in_the_session_is_not_typed() {
    let message = |text: &str, mark: Value| {
        let mut fields = json!({"message": {"content": text}});
        fields
            .as_object_mut()
            .unwrap()
            .extend(mark.as_object().unwrap().clone());
        fields
    };
    let session = Session::started("injected")
        .line("user", message("a skill's text", json!({"isMeta": true})))
        .line(
            "user",
            message("the story so far", json!({"isCompactSummary": true})),
        )
        .line(
            "user",
            message(
                "a task ended",
                json!({"origin": {"kind": "task-notification"}}),
            ),
        )
        .line(
            "user",
            message("a subagent's task", json!({"isSidechain": true})),
        )
        .line(
            "user",
            message("a lane's next step", json!({"entrypoint": "sdk-cli"})),
        )
        .typed("[T3 Code: the agent in T3 thread \"x\" sent this message, not the user.]\n\ngo on")
        .typed("Delegated task node:delegated-task:1 completed.")
        .typed("<task-notification>\n<task-id>1</task-id>")
        .typed("<command-name>/compact</command-name>")
        .typed("<local-command-stdout>Compacted</local-command-stdout>")
        .user(json!([
            {"type": "text", "text": "<system-reminder>\na note\n</system-reminder>"},
            {"type": "text", "text": "the typed part"}
        ]))
        .line(
            "user",
            message("typed at the prompt", json!({"origin": {"kind": "human"}})),
        );
    assert_eq!(texts_of(session), ["the typed part", "typed at the prompt"]);
}

#[test]
fn collecting_again_adds_only_what_is_new_and_keeps_what_was_deleted() {
    let world = World::holding(&[Session::started("one").typed("first")]);
    assert_eq!(world.collect().added, 1);
    let before = std::fs::read(world.records_file()).unwrap();
    assert_eq!(world.collect().added, 0);
    assert_eq!(std::fs::read(world.records_file()).unwrap(), before);

    std::fs::remove_dir_all(world.transcripts()).unwrap();
    world.write(&Session::started("two").typed("second"));
    let collected = world.collect();
    assert_eq!((collected.added, collected.kept), (1, 2));
    assert_eq!(world.texts(), ["first", "second"]);
}

#[test]
fn a_line_that_cannot_be_read_is_counted_and_skipped() {
    let world = World::holding(&[Session::started("one").typed("first")]);
    let path = world.transcripts().join("-a-project").join("one.jsonl");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("{\"type\":\"user\",\"mess");
    std::fs::write(&path, text).unwrap();
    let collected = world.collect();
    assert_eq!((collected.added, collected.unreadable_lines), (1, 1));
}

#[test]
fn a_broken_records_file_is_refused_without_quoting_it() {
    let world = World::holding(&[Session::started("one").typed("first")]);
    world.collect();
    std::fs::write(world.records_file(), "{\"id\": \"a\"}\n\"private words\"\n").unwrap();
    let refused = format!(
        "{:#}",
        collect(&[world.transcripts()], &world.dir.path().join("state")).unwrap_err()
    );
    assert!(refused.contains("line 2 of"), "{refused}");
    assert!(!refused.contains("private words"), "{refused}");
}

#[test]
fn a_folder_with_no_transcript_is_refused() {
    let world = World::holding(&[]);
    std::fs::create_dir(world.transcripts()).unwrap();
    let refused = collect(&[world.transcripts()], &world.dir.path().join("state")).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("no .jsonl transcript is under"),
        "{refused}"
    );
}

#[test]
fn only_the_owner_can_read_the_records() {
    let world = World::holding(&[Session::started("one").typed("first")]);
    world.collect();
    let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(world.records_file()), 0o600);
    assert_eq!(
        mode(world.records_file().parent().unwrap().to_path_buf()),
        0o700
    );
}

#[test]
fn a_record_is_written_without_the_passwords_and_tokens_in_its_text_and_calls() {
    let token = format!("ghp_{}", "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
    let mut session = Session::new("secret")
        .typed("the request")
        .line(
            "assistant",
            json!({"message": {"model": "claude", "content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": format!("login {token} --now")}},
                {"type": "tool_use", "name": "Write", "input": {"password": "hunter2", "n": 1}},
                {"type": "tool_use", "name": "Bash", "input": {"command": "say plum-otter-lantern 5432"}}
            ]}}),
        )
        .typed(&format!("use {token} and plum-otter-lantern, not 5432"));
    let world = World::holding(&[]);
    let checkout = world.dir.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&checkout)
        .status()
        .unwrap();
    assert!(init.success());
    std::fs::write(checkout.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(
        checkout.join(".env"),
        "PHRASE=plum-otter-lantern\nPORT=5432\n",
    )
    .unwrap();
    session.lines[1]["cwd"] = json!(checkout);
    world.write(&session);
    world.collect();

    let record = &world.records()[0];
    assert_eq!(record["text"], "use (hidden) and (hidden), not 5432");
    let inputs: Vec<&Value> = record["calls_before"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| &call["input"])
        .collect();
    assert_eq!(
        inputs,
        [
            &json!({"command": "login (hidden) --now"}),
            &json!({"password": "(hidden)", "n": 1}),
            &json!({"command": "say (hidden) 5432"}),
        ]
    );
}
