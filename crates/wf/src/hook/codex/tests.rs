use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::hook::{Answer, App, Call, Ended, Event, Moment, StartedBy};

fn read(moment: &str) -> Event {
    let fixtures: Value = serde_json::from_str(include_str!("fixtures.json")).unwrap();
    let input = &fixtures["moments"][moment]["input"];
    Event::read(App::Codex, input.to_string().as_bytes(), None)
        .unwrap_or_else(|| panic!("{moment}: {input}"))
}

fn patch(text: &str) -> Call {
    Call {
        id: None,
        tool: String::from("apply_patch"),
        input: json!({ "command": text }),
    }
}

fn names_of_the_edited_files(event: &Event) -> Vec<String> {
    let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &event.moment else {
        return Vec::new();
    };
    event
        .app
        .edited_files(call)
        .into_iter()
        .map(|file| event.folder.join(file).display().to_string())
        .collect()
}

#[test]
fn every_moment_is_read_from_the_documented_fields() {
    let start = read("session_starts");
    assert_eq!(start.app, App::Codex);
    assert_eq!(start.session, "s1");
    assert_eq!(start.folder, PathBuf::from("/repo/sub"));
    assert_eq!(start.moment, Moment::SessionStarts(StartedBy::New));
    let prompt = String::from("hello");
    assert_eq!(read("prompt_sent").moment, Moment::PromptSent { prompt });
    let call = Call {
        id: Some(String::from("c2")),
        tool: String::from("Bash"),
        input: json!({"command": "false"}),
    };
    assert_eq!(App::Codex.shell_command(&call), Some("false"));
    assert_eq!(
        read("before_a_command").moment,
        Moment::BeforeTool(call.clone())
    );
    let ended = Ended::Answered(json!("Exit code: 1"));
    assert_eq!(
        read("after_a_command").moment,
        Moment::AfterTool { call, ended }
    );
    assert_eq!(read("before_a_patch").subagent.as_deref(), Some("a1"));
    for (moment, held_before) in [("stops", false), ("stops_again", true)] {
        let stops = Moment::Stops {
            held_before,
            still_running: None,
        };
        assert_eq!(read(moment).moment, stops);
    }
    assert_eq!(read("session_ends").moment, Moment::SessionEnds);
}

#[test]
fn one_handler_names_the_same_file_for_an_edit_and_for_a_patch() {
    let edit = json!({
        "session_id": "s1", "cwd": "/repo/sub", "hook_event_name": "PreToolUse",
        "tool_name": "Edit", "tool_input": {"file_path": "/repo/sub/src/a.rs"},
    });
    let of_claude = Event::read(App::ClaudeCode, edit.to_string().as_bytes(), None).unwrap();
    let text = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-a\n+b\n*** End Patch";
    let of_codex = Event {
        moment: Moment::BeforeTool(patch(text)),
        ..read("before_a_patch")
    };
    assert_eq!(
        names_of_the_edited_files(&of_claude),
        ["/repo/sub/src/a.rs"]
    );
    assert_eq!(
        names_of_the_edited_files(&of_codex),
        names_of_the_edited_files(&of_claude)
    );
}

#[test]
fn a_patch_that_adds_moves_and_deletes_names_every_file_it_touches() {
    for moment in ["before_a_patch", "after_a_patch"] {
        assert_eq!(
            names_of_the_edited_files(&read(moment)),
            ["new", "old", "moved", "gone", "kept"].map(|name| format!("/repo/sub/src/{name}.rs"))
        );
    }
    let Moment::BeforeTool(call) = read("before_a_patch").moment else {
        panic!("a patch is a tool call");
    };
    assert_eq!(
        App::Codex.removed_files(&call),
        [Path::new("src/old.rs"), Path::new("src/gone.rs")]
    );
}

#[test]
fn a_file_that_a_patch_deletes_and_adds_again_is_not_removed() {
    let call = patch(
        "*** Begin Patch\n*** Delete File: a\n*** Add File: a\n+x\n*** Delete File: b\n*** End Patch",
    );
    assert_eq!(App::Codex.edited_files(&call), ["a", "b"].map(Path::new));
    assert_eq!(App::Codex.removed_files(&call), [Path::new("b")]);
}

#[test]
fn a_line_of_a_files_text_that_looks_like_a_header_names_no_file() {
    let text = "<<'EOF'\n*** Begin Patch\r\n*** Add File: a b.md\r\n+*** Delete File: x\r\n  *** Update File: c.md  \n@@\n *** Delete File: y\n-*** Add File: z\n *** End Patch\n+*** Move to: w\n*** Move to: v\n*** End of File\n*** Delete File: d.md\n*** End Patch\n*** Add File: late.md\nEOF";
    let call = patch(text);
    assert_eq!(
        App::Codex.edited_files(&call),
        ["a b.md", "c.md", "d.md"].map(Path::new)
    );
    assert_eq!(App::Codex.removed_files(&call), [Path::new("d.md")]);
    let in_a_shell = Call {
        tool: String::from("Bash"),
        ..call
    };
    assert_eq!(App::Codex.edited_files(&in_a_shell), [""; 0].map(Path::new));
}

#[test]
fn a_call_made_for_an_example_is_read_back_as_the_same_edit_or_command() {
    for app in [App::ClaudeCode, App::Codex] {
        let edits = app.call_that_edits(Path::new("src/a.rs"));
        assert_eq!(app.edited_files(&edits), [Path::new("src/a.rs")]);
        let runs = app.call_that_runs("make");
        assert_eq!(app.shell_command(&runs), Some("make"));
    }
}

#[test]
fn a_refusal_and_a_text_reach_codex_in_the_documented_form() {
    let answers = [
        Answer::ForAgent(String::from("one")),
        Answer::Refusal(String::from("no")),
        Answer::ForPerson(String::from("seen")),
    ];
    let reply = |moment: &str| read(moment).tell(&answers).reply.unwrap();
    assert_eq!(
        reply("before_a_patch"),
        json!({
            "systemMessage": "seen",
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "one",
                "permissionDecision": "deny",
                "permissionDecisionReason": "no",
            }
        })
    );
    for (moment, event) in [
        ("prompt_sent", "UserPromptSubmit"),
        ("after_a_patch", "PostToolUse"),
    ] {
        assert_eq!(
            reply(moment),
            json!({
                "systemMessage": "seen",
                "decision": "block",
                "reason": "no",
                "hookSpecificOutput": {"hookEventName": event, "additionalContext": "one"},
            })
        );
    }
    assert_eq!(
        reply("session_starts")["hookSpecificOutput"],
        json!({"hookEventName": "SessionStart", "additionalContext": "one\n\nno"})
    );
    assert_eq!(
        reply("stops"),
        json!({"systemMessage": "seen", "decision": "block", "reason": "one\n\nno"})
    );
    assert_eq!(reply("stops_again"), json!({"systemMessage": "seen"}));
}
