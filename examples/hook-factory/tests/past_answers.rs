#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const EARLIER: &str = "0a1b-earlier";
const LATER: &str = "0a1b-later";
const NOTHING: &str = "no settled question matches";

struct World {
    dir: tempfile::TempDir,
}

fn colour() -> Value {
    json!([{"question": "Which colour?", "options": [
        {"label": "Blue", "description": "as the sky"},
        {"label": "Green", "description": "as the lawn"},
    ]}])
}

fn asks(questions: &Value) -> Value {
    json!({"name": "AskUserQuestion", "input": {"questions": questions}})
}

fn answers(to_each: &Value) -> Value {
    json!({
        "said": "Your questions have been answered.", "failed": false,
        "about": {"questions": [], "answers": to_each},
    })
}

fn refuses(reason: &str) -> Value {
    json!({
        "said": format!("The user doesn't want to proceed with this tool use. To tell you how to proceed, the user said:\n{reason}"),
        "failed": true, "about": "Error",
    })
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.projects()).unwrap();
        let init = command_in_world("git", world.dir.path())
            .args(["init", "-q", "-b", "main"])
            .arg(world.at("repo"))
            .status();
        assert!(init.unwrap().success());
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn projects(&self) -> PathBuf {
        self.at("config/projects/a-project")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = support::hook_factory(&self.at(""));
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("CLAUDE_CODE_SESSION_ID", "0a1b-asking")
            .env("HOOK_RECAPS", "1")
            .env_remove("HOOK_HANDLERS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn session(&self, id: &str, day: u32, exchanges: &[(Value, Option<Value>)]) {
        let line = |second: usize, kind: &str, message: Value, about: &Value| {
            json!({
                "type": kind, "uuid": format!("{id}-{second}"), "sessionId": id,
                "timestamp": format!("2026-01-{day:02}T00:00:{second:02}Z"),
                "entrypoint": "cli", "cwd": self.at("repo"),
                "message": message, "toolUseResult": about,
            })
            .to_string()
        };
        let mut lines = vec![line(0, "user", json!({"content": "go on"}), &Value::Null)];
        for (nth, (call, answer)) in exchanges.iter().enumerate() {
            let call_id = format!("call-{nth}");
            let mut put = call.clone();
            put["type"] = json!("tool_use");
            put["id"] = json!(call_id);
            let put = json!({"id": call_id, "stop_reason": "tool_use", "content": [put]});
            lines.push(line(nth * 2 + 1, "assistant", put, &Value::Null));
            if let Some(answer) = answer {
                let given = json!({"content": [{
                    "type": "tool_result", "tool_use_id": call_id,
                    "content": answer["said"], "is_error": answer["failed"],
                }]});
                lines.push(line(nth * 2 + 2, "user", given, &answer["about"]));
            }
        }
        let transcript = self.projects().join(format!("{id}.jsonl"));
        std::fs::write(transcript, lines.join("\n") + "\n").unwrap();
        let written = self.command(&["sessions", "write", id]).output().unwrap();
        assert!(written.status.success(), "{written:?}");
    }

    fn finds(&self, words: &str) -> String {
        let mut server = self.command(&["mcp"]).spawn().unwrap();
        let asked = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "past_answers", "arguments": {"words": words}},
        });
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{asked}").unwrap();
        drop(stdin);
        let ended = server.wait_with_output().unwrap();
        let said = String::from_utf8(ended.stdout.clone()).unwrap();
        let answer = said
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|answer| answer["id"] == 1)
            .unwrap_or_else(|| panic!("{ended:?}"));
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn place(told: &str, part: &str) -> usize {
    told.find(part)
        .unwrap_or_else(|| panic!("no {part:?} in {told}"))
}

#[test]
fn an_answer_is_found_from_another_session_by_a_word_of_the_question_or_of_the_answer() {
    let world = World::new();
    let typed = "Mauve, like\nthe curtains";
    let given = answers(&json!({"Which colour?": typed}));
    world.session(EARLIER, 1, &[(asks(&colour()), Some(given))]);
    for words in ["COLOUR", "curtains"] {
        let told = world.finds(words);
        for part in [
            "answered 2026-01-01 00:00 UTC in the session 0a1b-earlier (claude-code)",
            "- Which colour?",
            "- offered: Blue (as the sky)",
            "- offered: Green (as the lawn)",
            "- typed: Mauve, like the curtains",
        ] {
            place(&told, part);
        }
        assert!(!told.contains("Asked for units"), "{told}");
    }
    assert!(world.finds("curtain").starts_with(NOTHING));
}

#[test]
fn a_changed_mind_shows_both_answers_newest_first_also_when_only_the_older_one_has_the_word() {
    let world = World::new();
    let chose = |chosen: &str| {
        let given = answers(&json!({"Which colour?": chosen}));
        [(asks(&colour()), Some(given))]
    };
    world.session(LATER, 9, &chose("Green"));
    world.session(EARLIER, 1, &chose("Blue"));
    world.session("0a1b-first", 1, &chose("Green"));
    for words in ["colour", "colour blue", "blue"] {
        let told = world.finds(words);
        assert!(
            place(&told, "chose: Green") < place(&told, "chose: Blue"),
            "{told}"
        );
        assert!(
            place(&told, "2026-01-09") < place(&told, "2026-01-01"),
            "{told}"
        );
        assert_eq!(told.matches("chose: Green").count(), 1, "{told}");
        place(&told, "0a1b-later (claude-code), and the same once before");
    }
}

#[test]
fn a_changed_mind_is_shown_whole_as_the_last_question_there_is_room_for() {
    let world = World::new();
    let about = |thing: &str, chosen: &str| {
        let question = format!("Which colour for the {thing}?");
        let mut put = colour();
        put[0]["question"] = json!(question);
        (asks(&put), Some(answers(&json!({question: chosen}))))
    };
    let newer: Vec<_> = (1..10)
        .map(|nth| about(&format!("room {nth}"), "Blue"))
        .collect();
    world.session("0a1b-rooms", 10, &newer);
    world.session(LATER, 9, &[about("roof", "Green")]);
    world.session(EARLIER, 2, &[about("roof", "Blue")]);
    world.session("0a1b-first", 1, &[about("shed", "Green")]);
    let told = world.finds("colour");
    let roof = &told[place(&told, "- answered 2026-01-09")..];
    assert!(
        place(roof, "chose: Green") < place(roof, "- answered 2026-01-02"),
        "{told}"
    );
    place(roof, "chose: Blue");
    assert_eq!(told.matches("for the room").count(), 9, "{told}");
    assert!(!told.contains("for the shed"), "{told}");
    assert!(
        told.ends_with("\n1 more match: narrow the words to see them"),
        "{told}"
    );
}

#[test]
fn a_list_of_forgotten_sessions_that_cannot_be_read_is_told_and_no_answer_is_shown() {
    let world = World::new();
    let given = answers(&json!({"Which colour?": "Blue"}));
    world.session(EARLIER, 1, &[(asks(&colour()), Some(given))]);
    let folder = world.at("state").join(lane::FORGOTTEN_DIR);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("sessions.json"), "{").unwrap();
    let told = world.finds("colour");
    place(&told, "could not be searched: ");
    place(&told, "cannot read the list of forgotten sessions");
    assert!(!told.contains("Blue"), "{told}");
}

#[test]
fn a_question_nobody_answered_and_a_refusal_without_a_reason_are_no_results() {
    let world = World::new();
    let push = json!({"name": "Bash", "input": {"command": "git push"}});
    let without_a_reason = json!({
        "said": "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.",
        "failed": true, "about": "User rejected tool use",
    });
    let skipped = answers(&json!({}));
    let named = answers(&json!({"Which name?": "Rowan"}));
    world.session(
        EARLIER,
        1,
        &[
            (asks(&colour()), Some(skipped)),
            (push, Some(without_a_reason)),
            (
                asks(&json!([{"question": "Which name?", "options": []}])),
                Some(named),
            ),
            (asks(&colour()), None),
        ],
    );
    let told = world.finds("which");
    place(&told, "typed: Rowan");
    assert!(!told.contains("colour"), "{told}");
    for words in ["colour", "push"] {
        let told = world.finds(words);
        assert!(told.starts_with(NOTHING), "{told}");
    }
}

#[test]
fn a_refusal_is_found_by_its_reason_and_by_what_was_refused() {
    let world = World::new();
    let push = json!({"name": "Bash", "input": {"command": "git push"}});
    world.session(
        EARLIER,
        1,
        &[
            (push, Some(refuses("wait for the review"))),
            (asks(&colour()), Some(refuses("paint nothing"))),
        ],
    );
    for words in ["push", "review"] {
        let told = world.finds(words);
        place(&told, "- refused 2026-01-01 00:00 UTC in the session");
        place(&told, "- Bash: git push");
        place(&told, "- refused, saying: wait for the review");
    }
    for words in ["colour", "paint"] {
        place(&world.finds(words), "- typed instead: paint nothing");
    }
}

#[test]
fn an_answer_goes_with_the_recap_of_its_session() {
    let world = World::new();
    for (id, day, colour_chosen) in [(EARLIER, 1, "Blue"), (LATER, 2, "Green")] {
        let given = answers(&json!({"Which colour?": colour_chosen}));
        world.session(id, day, &[(asks(&colour()), Some(given))]);
    }
    (recaps::RECAPS.remove)(&world.at("state"), &|held| held.sessions == [LATER]).unwrap();
    let told = world.finds("colour");
    place(&told, "chose: Blue");
    assert!(!told.contains("chose: Green"), "{told}");
    std::fs::write(
        world.at("state/recaps/claude-code.broken.json"),
        "not a recap",
    )
    .unwrap();
    assert_eq!(world.finds("colour"), told);
}
