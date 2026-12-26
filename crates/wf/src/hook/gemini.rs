use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::in_claude_codes_words::{InputNamed, SHELL, Words, folder_of_the_shell};
use super::told::{Heard, Told, Untold};
use super::{App, Call, Ended, Event, Moment, StartedBy, Step};

const WORDS: Words = Words {
    wfs_tools_begin: Some("mcp_wf_"),
    tools: &[
        ("run_shell_command", "Bash"),
        ("read_file", "Read"),
        ("read_many_files", "Read"),
        ("write_file", "Write"),
        ("replace", "Edit"),
        ("glob", "Glob"),
        ("grep_search", "Grep"),
        ("search_file_content", "Grep"),
        ("list_directory", "LS"),
        ("web_fetch", "WebFetch"),
        ("google_web_search", "WebSearch"),
        ("write_todos", "TodoWrite"),
        ("ask_user", "AskUserQuestion"),
    ],
    inputs: &[InputNamed {
        of_tools: &[SHELL],
        here: "is_background",
        there: "run_in_background",
    }],
};

const EXIT_CODE: &str = "Exit Code:";
const OUTPUT_BEGINS: &str = "Output: ";

#[derive(Deserialize)]
struct Input {
    session_id: String,
    cwd: PathBuf,
    #[serde(flatten)]
    at: At,
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name")]
enum At {
    SessionStart {
        source: Source,
    },
    BeforeAgent {
        prompt: String,
    },
    BeforeTool(ToolUse),
    AfterTool {
        #[serde(flatten)]
        ran: ToolUse,
        #[serde(default)]
        tool_response: Value,
    },
    AfterAgent {
        #[serde(default)]
        stop_hook_active: bool,
    },
    SessionEnd,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Resume,
    #[serde(other)]
    New,
}

#[derive(Deserialize)]
struct ToolUse {
    tool_name: String,
    #[serde(default)]
    tool_input: Value,
}

impl From<ToolUse> for Call {
    fn from(ran: ToolUse) -> Call {
        WORDS.put(Call {
            id: None,
            tool: ran.tool_name,
            input: ran.tool_input,
        })
    }
}

pub fn event(input: &[u8], step: Option<Step>) -> Option<Event> {
    let input: Input = serde_json::from_slice(input).ok()?;
    let moment = match input.at {
        At::SessionStart { source } => Moment::SessionStarts(match source {
            Source::Resume => StartedBy::Resumed,
            Source::New => StartedBy::New,
        }),
        At::BeforeAgent { prompt } => Moment::PromptSent { prompt },
        At::BeforeTool(asked) => Moment::BeforeTool(asked.into()),
        At::AfterTool { ran, tool_response } => Moment::AfterTool {
            call: ran.into(),
            ended: ended(tool_response),
        },
        At::AfterAgent { stop_hook_active } => Moment::Stops {
            held_before: stop_hook_active,
            still_running: None,
        },
        At::SessionEnd => Moment::SessionEnds,
    };
    let folder = match moment.call().and_then(shells_folder) {
        Some(shells) => input.cwd.join(shells),
        None => input.cwd,
    };
    Some(Event {
        app: App::Gemini,
        session: input.session_id,
        subagent: None,
        folder,
        step,
        permission_mode: None,
        moment,
    })
}

fn shells_folder(call: &Call) -> Option<&str> {
    folder_of_the_shell(call, "dir_path")
}

pub fn exit_code(answer: &Value) -> Option<i64> {
    let text = answer["llmContent"].as_str()?;
    let mut last_first = text.lines().rev();
    last_first.find_map(|line| line.strip_prefix(EXIT_CODE)?.trim().parse().ok())
}

pub fn printed(answer: &Value) -> Option<String> {
    let text = answer["llmContent"].as_str()?;
    let lines = text
        .lines()
        .map(|line| line.strip_prefix(OUTPUT_BEGINS).unwrap_or(line));
    Some(lines.collect::<Vec<_>>().join("\n"))
}

fn ended(response: Value) -> Ended {
    match response.get("error") {
        None | Some(Value::Null) => Ended::Answered(response),
        Some(Value::String(error)) => Ended::Failed(error.clone()),
        Some(error) => Ended::Failed(
            error["message"]
                .as_str()
                .map_or_else(|| error.to_string(), str::to_owned),
        ),
    }
}

fn event_name(moment: &Moment) -> &'static str {
    match moment {
        Moment::SessionStarts(_) => "SessionStart",
        Moment::PromptSent { .. } => "BeforeAgent",
        Moment::BeforeTool(_) => "BeforeTool",
        Moment::AfterTool { .. } => "AfterTool",
        Moment::Stops { .. } => "AfterAgent",
        Moment::SessionEnds => "SessionEnd",
    }
}

pub fn tell(moment: &Moment, heard: &Heard) -> Told {
    let mut reply = Map::new();
    let mut untold = Vec::new();
    let context = match moment {
        Moment::SessionStarts(_) | Moment::AfterTool { .. } => heard.told_after_the_call(),
        Moment::PromptSent { .. } if !heard.for_agent.is_empty() => {
            Some(json!(heard.for_agent.join("\n\n")))
        }
        _ => None,
    };
    if let Some(context) = context {
        reply.insert(
            "hookSpecificOutput".into(),
            json!({"hookEventName": event_name(moment), "additionalContext": context}),
        );
    }
    if let Some(lines) = heard.lines_for_the_person() {
        reply.insert("systemMessage".into(), lines);
    }
    match (moment, heard.why_refused(moment)) {
        (Moment::SessionStarts(_) | Moment::AfterTool { .. }, _) => {}
        (_, Some(why)) => {
            reply.insert("decision".into(), json!("deny"));
            reply.insert("reason".into(), json!(why));
        }
        (Moment::BeforeTool(_), None) => untold = heard.untold(&[Untold::ForAgent]),
        (_, None) => {}
    }
    Told {
        shown_first: Vec::new(),
        reply: (!reply.is_empty()).then_some(Value::Object(reply)),
        untold,
    }
}
