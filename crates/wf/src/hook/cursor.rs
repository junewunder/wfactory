use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value, json};

use super::in_claude_codes_words::{InputNamed, NAMES_ONE_FILE, Words, folder_of_the_shell};
use super::told::{Heard, Told, Untold};
use super::{App, Call, Ended, Event, Moment, StartedBy, Step};

const DELETE: &str = "Delete";
const COMPLETED: &str = "completed";

const WORDS: Words = Words {
    wfs_tools_begin: None,
    tools: &[("Shell", "Bash")],
    inputs: &[InputNamed {
        of_tools: NAMES_ONE_FILE,
        here: "path",
        there: "file_path",
    }],
};

#[derive(Deserialize)]
struct Input {
    conversation_id: Option<String>,
    session_id: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    workspace_roots: Vec<PathBuf>,
    #[serde(flatten)]
    at: At,
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name", rename_all = "camelCase")]
enum At {
    #[serde(alias = "SessionStart")]
    SessionStart,
    #[serde(alias = "UserPromptSubmit")]
    BeforeSubmitPrompt { prompt: String },
    #[serde(alias = "PreToolUse")]
    PreToolUse(ToolUse),
    #[serde(alias = "PostToolUse")]
    PostToolUse {
        #[serde(flatten)]
        ran: ToolUse,
        #[serde(default)]
        tool_output: Value,
    },
    #[serde(alias = "PostToolUseFailure")]
    PostToolUseFailure {
        #[serde(flatten)]
        ran: ToolUse,
        error_message: String,
    },
    #[serde(alias = "Stop")]
    Stop {
        status: String,
        #[serde(default)]
        loop_count: u64,
    },
    #[serde(alias = "SessionEnd")]
    SessionEnd,
}

#[derive(Deserialize)]
struct ToolUse {
    tool_use_id: Option<String>,
    tool_name: String,
    #[serde(default)]
    tool_input: Value,
}

impl From<ToolUse> for Call {
    fn from(ran: ToolUse) -> Call {
        WORDS.put(Call {
            id: ran.tool_use_id,
            tool: ran.tool_name,
            input: ran.tool_input,
        })
    }
}

#[derive(Deserialize)]
struct Signs {
    cursor_version: Option<IgnoredAny>,
}

pub fn sent(input: &[u8]) -> bool {
    serde_json::from_slice(input).is_ok_and(|signs: Signs| signs.cursor_version.is_some())
}

impl Input {
    fn folder(&self) -> Option<PathBuf> {
        let named = self
            .cwd
            .iter()
            .chain(&self.workspace_roots)
            .find(|folder| !folder.as_os_str().is_empty())?;
        Some(named.clone())
    }
}

pub fn event(input: &[u8], step: Option<Step>) -> Option<Event> {
    let input: Input = serde_json::from_slice(input).ok()?;
    let folder = input.folder()?;
    let moment = match input.at {
        At::SessionStart => Moment::SessionStarts(StartedBy::New),
        At::BeforeSubmitPrompt { prompt } => Moment::PromptSent { prompt },
        At::PreToolUse(asked) => Moment::BeforeTool(asked.into()),
        At::PostToolUse { ran, tool_output } => Moment::AfterTool {
            call: ran.into(),
            ended: Ended::Answered(unwrapped(tool_output)),
        },
        At::PostToolUseFailure { ran, error_message } => Moment::AfterTool {
            call: ran.into(),
            ended: Ended::Failed(error_message),
        },
        At::Stop { status, loop_count } => Moment::Stops {
            held_before: loop_count > 0 || status != COMPLETED,
            still_running: None,
        },
        At::SessionEnd => Moment::SessionEnds,
    };
    let folder = match moment.call().and_then(shells_folder) {
        Some(shells) => folder.join(shells),
        None => folder,
    };
    Some(Event {
        app: App::Cursor,
        session: input.conversation_id.or(input.session_id)?,
        subagent: None,
        folder,
        step,
        permission_mode: None,
        moment,
    })
}

fn shells_folder(call: &Call) -> Option<&str> {
    folder_of_the_shell(call, "working_directory")
}

fn unwrapped(output: Value) -> Value {
    match &output {
        Value::String(text) => serde_json::from_str(text).unwrap_or(output),
        _ => output,
    }
}

pub fn says_what_it_does_in(tool: &str) -> Option<&'static str> {
    (tool == DELETE).then_some("file_path")
}

pub fn deleted_file(call: &Call) -> Option<&Path> {
    if call.tool != DELETE {
        return None;
    }
    ["file_path", "path"]
        .iter()
        .find_map(|name| call.input[*name].as_str())
        .map(Path::new)
}

pub fn tell(moment: &Moment, heard: &Heard) -> Told {
    let why_refused = heard.why_refused(moment);
    let (reply, cannot_be_told): (_, &[Untold]) = match moment {
        Moment::SessionStarts(_) | Moment::AfterTool { .. } => (
            heard
                .told_after_the_call()
                .map(|text| json!({ "additional_context": text })),
            &[Untold::ForPerson],
        ),
        Moment::PromptSent { .. } => match why_refused {
            Some(why) => {
                let shown = [heard.for_person.as_slice(), &[why]].concat().join("\n\n");
                (
                    Some(json!({"continue": false, "user_message": shown})),
                    &[Untold::ForAgent],
                )
            }
            None => (None, &[Untold::ForAgent, Untold::ForPerson]),
        },
        Moment::BeforeTool(_) => match why_refused {
            Some(why) => {
                let mut reply = Map::new();
                reply.insert("permission".into(), json!("deny"));
                reply.insert("agent_message".into(), json!(why));
                if let Some(lines) = heard.lines_for_the_person() {
                    reply.insert("user_message".into(), lines);
                }
                (Some(Value::Object(reply)), &[])
            }
            None => (None, &[Untold::ForAgent, Untold::ForPerson]),
        },
        Moment::Stops { .. } => (
            why_refused.map(|why| json!({ "followup_message": why })),
            &[Untold::ForPerson],
        ),
        Moment::SessionEnds => (None, &[]),
    };
    Told {
        shown_first: Vec::new(),
        reply,
        untold: heard.untold(cannot_be_told),
    }
}
