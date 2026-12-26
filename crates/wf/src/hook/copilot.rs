use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use super::codex::{self, PATCH};
use super::in_claude_codes_words::{InputNamed, NAMES_ONE_FILE, Words};
use super::told::{Heard, Told, Untold};
use super::{App, Call, Ended, Event, Moment, Step, claude_code};

const WORDS: Words = Words {
    wfs_tools_begin: Some("wf-"),
    tools: &[
        ("bash", "Bash"),
        ("powershell", "Bash"),
        ("view", "Read"),
        ("create", "Write"),
        ("edit", "Edit"),
        ("str_replace_editor", "Edit"),
        ("grep", "Grep"),
        ("rg", "Grep"),
        ("glob", "Glob"),
        ("web_fetch", "WebFetch"),
        ("web_search", "WebSearch"),
        ("ask_user", "AskUserQuestion"),
        ("update_todo", "TodoWrite"),
        ("task", "Agent"),
    ],
    inputs: &[InputNamed {
        of_tools: NAMES_ONE_FILE,
        here: "path",
        there: "file_path",
    }],
};

#[derive(Deserialize)]
struct Signs {
    timestamp: Option<IgnoredAny>,
    transcript_path: Option<IgnoredAny>,
    stop_reason: Option<IgnoredAny>,
}

pub fn sent(input: &[u8]) -> bool {
    serde_json::from_slice(input).is_ok_and(|signs: Signs| {
        signs.timestamp.is_some()
            && (signs.transcript_path.is_none() || signs.stop_reason.is_some())
    })
}

pub fn event(input: &[u8], step: Option<Step>) -> Option<Event> {
    let event = claude_code::event(input, step)?;
    Some(Event {
        app: App::Copilot,
        moment: event.moment.with_its_call(in_claude_codes_words),
        ..event
    })
}

pub fn printed(answer: &Value) -> Option<String> {
    answer["text_result_for_llm"].as_str().map(str::to_owned)
}

fn in_claude_codes_words(call: Call) -> Call {
    match patch_in(&call.input) {
        Some(patch) => Call {
            id: call.id,
            tool: PATCH.to_owned(),
            input: json!({ "command": patch }),
        },
        None => WORDS.put(call),
    }
}

fn patch_in(input: &Value) -> Option<&str> {
    let is_a_patch = |text: &&str| codex::begins_a_patch(text);
    match input {
        Value::String(text) => Some(text.as_str()).filter(is_a_patch),
        Value::Object(fields) => ["input", "patch"]
            .iter()
            .filter_map(|name| fields.get(*name)?.as_str())
            .find(is_a_patch),
        _ => None,
    }
}

pub fn tell(moment: &Moment, heard: &Heard) -> Told {
    let why_refused = heard.why_refused(moment);
    let (reply, cannot_be_told): (_, &[Untold]) = match moment {
        Moment::SessionStarts(_)
        | Moment::AfterTool {
            ended: Ended::Answered(_),
            ..
        } => (
            heard
                .told_after_the_call()
                .map(|text| json!({ "additionalContext": text })),
            &[],
        ),
        Moment::BeforeTool(_) => match why_refused {
            Some(why) => (
                Some(json!({"permissionDecision": "deny", "permissionDecisionReason": why})),
                &[],
            ),
            None => (None, &[Untold::ForAgent]),
        },
        Moment::Stops { .. } => (
            why_refused.map(|why| json!({"decision": "block", "reason": why})),
            &[],
        ),
        Moment::PromptSent { .. }
        | Moment::AfterTool {
            ended: Ended::Failed(_),
            ..
        }
        | Moment::SessionEnds => (None, &[Untold::ForAgent, Untold::Refusal]),
    };
    Told {
        shown_first: heard
            .for_person
            .iter()
            .map(|line| json!({"type": "progress", "message": line}))
            .collect(),
        reply,
        untold: heard.untold(cannot_be_told),
    }
}
