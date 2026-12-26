use std::path::Path;

use serde_json::{Value, json};

use super::told::{Told, Untold};
use super::{Answer, App, Event, Moment, Step};

const OTHER_APPS: [(App, &str); 3] = [
    (App::Copilot, include_str!("copilot/fixtures.json")),
    (App::Cursor, include_str!("cursor/fixtures.json")),
    (App::Gemini, include_str!("gemini/fixtures.json")),
];

fn moments_of(app: App) -> Value {
    let (_, text) = OTHER_APPS.iter().find(|(one, _)| *one == app).unwrap();
    serde_json::from_str::<Value>(text).unwrap()["moments"].clone()
}

fn read_as(asked_as: App, input: &Value) -> Option<Event> {
    Event::read(asked_as, input.to_string().as_bytes(), None)
}

fn read(app: App, moment: &str) -> Event {
    let input = &moments_of(app)[moment]["input"];
    read_as(app, input).unwrap_or_else(|| panic!("{app} {moment}: {input}"))
}

fn told(app: App, moment: &str, answers: &[Answer]) -> Told {
    read(app, moment).tell(answers)
}

fn every_answer() -> [Answer; 3] {
    [
        Answer::ForAgent(String::from("one")),
        Answer::Refusal(String::from("no")),
        Answer::ForPerson(String::from("seen")),
    ]
}

fn texts() -> [Answer; 2] {
    [
        Answer::ForAgent(String::from("one")),
        Answer::ForPerson(String::from("seen")),
    ]
}

#[test]
fn every_documented_input_of_another_app_is_the_event_claude_codes_would_be() {
    for (app, _) in OTHER_APPS {
        for (name, moment) in moments_of(app).as_object().unwrap() {
            let as_claude_code = read_as(App::ClaudeCode, &moment["as_claude_code"]).unwrap();
            assert_eq!(as_claude_code.app, App::ClaudeCode, "{app} {name}");
            assert_eq!(
                read(app, name),
                Event {
                    app,
                    ..as_claude_code
                },
                "{app} {name}"
            );
        }
    }
}

#[test]
fn an_event_copilot_or_cursor_sends_through_claude_codes_settings_is_known_as_its_own() {
    for app in [App::Copilot, App::Cursor] {
        for (name, moment) in moments_of(app).as_object().unwrap() {
            assert_eq!(
                read_as(App::ClaudeCode, &moment["input"]),
                Some(read(app, name)),
                "{app} {name}"
            );
        }
    }
}

#[test]
fn claude_codes_own_event_stays_its_own_if_it_ever_gets_a_time() {
    for event in ["Stop", "SessionEnd"] {
        let input = json!({
            "session_id": "s1", "cwd": "/repo", "transcript_path": "/t",
            "timestamp": "2026-12-25T10:00:00.000Z", "hook_event_name": event,
        });
        assert_eq!(
            read_as(App::ClaudeCode, &input).unwrap().app,
            App::ClaudeCode
        );
    }
}

#[test]
fn a_command_and_an_edited_file_are_found_in_every_apps_calls() {
    for (app, _) in OTHER_APPS {
        for (moment, command, file) in [
            ("before_a_command", Some("false"), None),
            ("after_an_edit", None, Some("/repo/sub/src/a.rs")),
        ] {
            let event = read(app, moment);
            let call = event.moment.call().unwrap();
            assert_eq!(app.shell_command(call), command, "{app}");
            let files: Vec<&Path> = file.into_iter().map(Path::new).collect();
            assert_eq!(app.edited_files(call), files, "{app}");
        }
    }
}

#[test]
fn a_patch_in_copilot_and_a_deletion_in_cursor_name_the_files_they_remove() {
    let patch =
        "*** Begin Patch\n*** Update File: a.rs\n@@\n-a\n+b\n*** Delete File: b.rs\n*** End Patch";
    let mut input = moments_of(App::Copilot)["before_an_edit"]["input"].clone();
    for patched in [
        json!(patch),
        json!({ "input": patch }),
        json!({ "patch": patch }),
    ] {
        input["tool_input"] = patched;
        let event = read_as(App::Copilot, &input).unwrap();
        let call = event.moment.call().unwrap();
        assert_eq!(
            event.app.edited_files(call),
            ["a.rs", "b.rs"].map(Path::new)
        );
        assert_eq!(event.app.removed_files(call), [Path::new("b.rs")]);
    }
    let mut input = moments_of(App::Cursor)["before_an_edit"]["input"].clone();
    input["tool_name"] = json!("Delete");
    let event = read_as(App::Cursor, &input).unwrap();
    let call = event.moment.call().unwrap();
    let gone = [Path::new("/repo/sub/src/a.rs")];
    assert_eq!(event.app.edited_files(call), gone);
    assert_eq!(event.app.removed_files(call), gone);
}

#[test]
fn a_file_whose_text_holds_a_patch_is_no_patch_in_copilot() {
    let mut input = moments_of(App::Copilot)["before_an_edit"]["input"].clone();
    input["tool_input"] =
        json!({"path": "notes.md", "new_str": "*** Begin Patch\n*** Delete File: b.rs"});
    let event = read_as(App::Copilot, &input).unwrap();
    let call = event.moment.call().unwrap();
    assert_eq!(event.app.edited_files(call), [Path::new("notes.md")]);
}

#[test]
fn a_shells_own_folder_is_where_its_command_runs() {
    let mut input = moments_of(App::Gemini)["before_a_command"]["input"].clone();
    input["tool_input"]["dir_path"] = json!("deeper");
    let event = read_as(App::Gemini, &input).unwrap();
    assert_eq!(event.folder, Path::new("/repo/sub/deeper"));
}

#[test]
fn a_refusal_before_a_call_denies_it_in_each_apps_form_with_the_text_beside_it() {
    let at = |app| told(app, "before_a_command", &every_answer());
    let copilot = at(App::Copilot);
    assert_eq!(
        copilot.lines(),
        [
            json!({"type": "progress", "message": "seen"}),
            json!({"permissionDecision": "deny", "permissionDecisionReason": "no\n\none"}),
        ]
    );
    let cursor = at(App::Cursor);
    assert_eq!(
        cursor.lines(),
        [json!({"permission": "deny", "agent_message": "no\n\none", "user_message": "seen"})]
    );
    let gemini = at(App::Gemini);
    assert_eq!(
        gemini.lines(),
        [json!({"systemMessage": "seen", "decision": "deny", "reason": "no\n\none"})]
    );
    for told in [copilot, cursor, gemini] {
        assert_eq!(told.untold, []);
    }
}

#[test]
fn text_for_the_agent_reaches_it_at_a_start_and_after_a_call_and_a_late_refusal_is_told_there() {
    for (moment, text) in [
        ("session_starts", "one\n\nno"),
        ("after_a_command", "no\n\none"),
    ] {
        let at = |app| told(app, moment, &every_answer());
        let copilot = at(App::Copilot);
        assert_eq!(copilot.reply, Some(json!({ "additionalContext": text })));
        assert_eq!(copilot.untold, []);
        let cursor = at(App::Cursor);
        assert_eq!(cursor.lines(), [json!({ "additional_context": text })]);
        assert_eq!(cursor.untold, [Untold::ForPerson]);
        let gemini = at(App::Gemini);
        let event = match moment {
            "session_starts" => "SessionStart",
            _ => "AfterTool",
        };
        assert_eq!(
            gemini.lines(),
            [json!({
                "systemMessage": "seen",
                "hookSpecificOutput": {"hookEventName": event, "additionalContext": text},
            })]
        );
        assert_eq!(gemini.untold, []);
    }
}

#[test]
fn a_stop_is_held_in_each_apps_form_and_one_held_before_or_by_the_person_is_not() {
    let why = "one\n\nno";
    for (app, held) in [
        (App::Copilot, json!({"decision": "block", "reason": why})),
        (App::Cursor, json!({ "followup_message": why })),
        (
            App::Gemini,
            json!({"systemMessage": "seen", "decision": "deny", "reason": why}),
        ),
    ] {
        assert_eq!(told(app, "stops", &every_answer()).reply, Some(held));
        let again = told(app, "stops_again", &[Answer::ForAgent(String::from("one"))]);
        assert_eq!(again, Told::default(), "{app}");
    }
    let aborted = told(App::Cursor, "stopped_by_the_person", &every_answer());
    assert_eq!(aborted.reply, None);
}

#[test]
fn a_refused_prompt_is_stopped_where_the_app_can_and_said_to_be_untold_where_it_cannot() {
    let at = |app| told(app, "prompt_sent", &every_answer());
    let copilot = at(App::Copilot);
    assert_eq!(copilot.reply, None);
    assert_eq!(copilot.untold, [Untold::ForAgent, Untold::Refusal]);
    let cursor = at(App::Cursor);
    assert_eq!(
        cursor.reply,
        Some(json!({"continue": false, "user_message": "seen\n\nno"}))
    );
    assert_eq!(cursor.untold, [Untold::ForAgent]);
    let gemini = at(App::Gemini);
    assert_eq!(
        gemini.reply,
        Some(json!({
            "systemMessage": "seen", "decision": "deny", "reason": "no",
            "hookSpecificOutput": {"hookEventName": "BeforeAgent", "additionalContext": "one"},
        }))
    );
    assert_eq!(gemini.untold, []);
}

#[test]
fn a_line_for_the_person_is_never_sent_as_text_for_the_agent() {
    for (app, _) in OTHER_APPS {
        for moment in moments_of(app).as_object().unwrap().keys() {
            let told = told(app, moment, &[Answer::ForPerson(String::from("seen"))]);
            let ends = read(app, moment).moment == Moment::SessionEnds;
            match app {
                _ if ends => assert_eq!(told, Told::default()),
                App::Cursor => {
                    assert!(told.lines().is_empty(), "{moment}: {told:?}");
                    assert_eq!(told.untold, [Untold::ForPerson], "{moment}");
                }
                App::Copilot => assert_eq!(
                    told.lines(),
                    [json!({"type": "progress", "message": "seen"})]
                ),
                _ => assert_eq!(told.lines(), [json!({"systemMessage": "seen"})]),
            }
        }
    }
}

#[test]
fn text_with_no_refusal_beside_it_lets_a_call_through_and_is_untold() {
    for (app, untold) in [
        (App::Copilot, vec![Untold::ForAgent]),
        (App::Cursor, vec![Untold::ForAgent, Untold::ForPerson]),
        (App::Gemini, vec![Untold::ForAgent]),
    ] {
        let told = told(app, "before_a_command", &texts());
        assert_eq!(told.untold, untold);
        for line in told.lines() {
            assert!(!line.to_string().contains("deny"), "{app}: {line}");
        }
    }
    let failed = told(App::Copilot, "after_a_failure", &texts());
    assert_eq!(
        (failed.reply, failed.untold),
        (None, vec![Untold::ForAgent])
    );
}

#[test]
fn text_and_a_refusal_after_a_failed_call_reach_the_agent_in_cursor_and_not_in_copilot() {
    let cursor = told(App::Cursor, "after_a_failure", &every_answer());
    assert_eq!(
        cursor.lines(),
        [json!({ "additional_context": "no\n\none" })]
    );
    assert_eq!(cursor.untold, [Untold::ForPerson]);
    let copilot = told(App::Copilot, "after_a_failure", &every_answer());
    assert_eq!(copilot.reply, None);
    assert_eq!(copilot.untold, [Untold::ForAgent, Untold::Refusal]);
}

#[test]
fn a_call_of_wfs_own_tool_has_its_served_name_unless_the_app_leaves_the_server_out() {
    for (app, tool) in [
        (App::Copilot, lane::served_name("run_check")),
        (App::Cursor, String::from("MCP:run_check")),
        (App::Gemini, lane::served_name("run_check")),
    ] {
        let event = read(app, "before_one_of_wfs_tools");
        assert_eq!(event.moment.call().unwrap().tool, tool, "{app}");
    }
}

fn before_a_command_in(app: App, mode: Option<&str>, step: Option<Step>) -> Event {
    let mut input = match app {
        App::ClaudeCode | App::Codex => json!({
            "session_id": "s1", "cwd": "/repo", "hook_event_name": "PreToolUse",
            "tool_name": "Bash", "tool_input": {"command": "a"},
        }),
        app => moments_of(app)["before_a_command"]["input"].clone(),
    };
    if let Some(mode) = mode {
        input["permission_mode"] = json!(mode);
    }
    Event::read(app, input.to_string().as_bytes(), step).unwrap()
}

#[test]
fn a_question_reaches_a_person_only_where_the_app_is_known_to_prompt_and_is_a_refusal_elsewhere() {
    let of_a_lane = Step {
        unit: tracker::UnitId(1),
        attempt: 1,
        effect: 1,
    };
    let modes = [
        (Some("default"), true),
        (Some("acceptEdits"), true),
        (Some("plan"), true),
        (Some("auto"), true),
        (Some("dontAsk"), false),
        (Some("bypassPermissions"), false),
        (Some("a mode to come"), false),
        (None, false),
    ];
    for app in [
        App::ClaudeCode,
        App::Codex,
        App::Copilot,
        App::Cursor,
        App::Gemini,
    ] {
        for (mode, is_known_to_prompt) in modes {
            for step in [None, Some(of_a_lane)] {
                let asks = Answer::Ask(String::from("sure?"));
                let event = before_a_command_in(app, mode, step);
                let is_refused = event.is_refused_by(std::slice::from_ref(&asks));
                let said = event.tell(&[asks]).reply.unwrap().to_string();
                let prompts = app == App::ClaudeCode && is_known_to_prompt && step.is_none();
                let context = format!("{app} {mode:?} {step:?}: {said}");
                assert_eq!(is_refused, !prompts, "{context}");
                assert_eq!(said.contains("\"ask\""), prompts, "{context}");
                assert_eq!(said.contains("\"deny\""), !prompts, "{context}");
                assert!(said.contains("sure?"), "{context}");
            }
        }
    }
}

#[test]
fn a_refusal_beside_a_question_wins_and_tells_both() {
    let answers = [
        Answer::Ask(String::from("sure?")),
        Answer::Refusal(String::from("no")),
    ];
    let told = before_a_command_in(App::ClaudeCode, Some("default"), None).tell(&answers);
    let said = &told.reply.unwrap()["hookSpecificOutput"];
    assert_eq!(said["permissionDecision"], "deny");
    assert_eq!(said["permissionDecisionReason"], "no\n\nsure?");
}

#[test]
fn the_other_apps_let_the_agent_be_told_after_a_call_and_copilot_only_of_an_answered_one() {
    for (app, _) in OTHER_APPS {
        let lets = |moment: &str| read(app, moment).lets_the_agent_be_told();
        assert!(!lets("before_a_command"), "{app}");
        assert!(lets("after_a_command"), "{app}");
        assert_eq!(lets("after_a_failure"), app != App::Copilot, "{app}");
    }
}
