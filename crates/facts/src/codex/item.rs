use std::path::Path;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use wf::report::BASH_TOOL;

use super::history::folder_in;
use crate::event::What;

const EDIT: &str = "Edit";
const WEB_SEARCH: &str = "WebSearch";
const AGENT: &str = "Agent";
const SEND_MESSAGE: &str = "SendMessage";
const COMMENTARY: &str = "commentary";
const COMPLETED: &str = "completed";
const DECLINED: &str = "declined";
const NOT_A_CALL_OF_ITS_OWN: [&str; 2] = ["user_shell", "unified_exec_interaction"];
const RUNS_A_SCRIPT: [&str; 2] = ["-lc", "-c"];

pub(super) enum Item {
    Asked(String),
    Answered { text: String, ends_the_turn: bool },
    Called(Called),
    Compacted,
    SaysNothing,
    Unknown,
}

pub(super) struct Called {
    id: String,
    tool: String,
    input: Value,
    folder: Option<String>,
    status: String,
    exit: Option<i32>,
    said: String,
}

#[derive(Deserialize)]
struct Said {
    content: Vec<Block>,
    phase: Option<String>,
}

#[derive(Deserialize)]
struct Block {
    text: Option<String>,
}

#[derive(Deserialize)]
struct Ran {
    id: String,
    command: Vec<String>,
    cwd: Option<String>,
    source: Option<String>,
    status: String,
    exit_code: Option<i32>,
    aggregated_output: Option<String>,
}

#[derive(Deserialize)]
struct Changed {
    id: String,
    changes: Value,
    status: String,
    stdout: Option<String>,
    stderr: Option<String>,
}

#[derive(Deserialize)]
struct AskedAServer {
    id: String,
    server: String,
    tool: String,
    #[serde(default)]
    arguments: Value,
    status: String,
    result: Option<Told>,
    error: Option<Failed>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    #[serde(default)]
    content: Vec<Block>,
    #[serde(default)]
    is_error: Option<bool>,
}

#[derive(Deserialize)]
struct Failed {
    message: String,
}

#[derive(Deserialize)]
struct WithASubagent {
    id: String,
    kind: String,
    agent_thread_id: Option<String>,
}

#[derive(Deserialize)]
struct Extension {
    id: String,
    kind: String,
    query: Option<String>,
}

fn joined(blocks: Vec<Block>) -> String {
    let texts: Vec<String> = blocks.into_iter().filter_map(|block| block.text).collect();
    texts.join("\n")
}

fn as_typed(command: Vec<String>) -> String {
    match command.as_slice() {
        [_, flag, script] if RUNS_A_SCRIPT.contains(&flag.as_str()) => script.clone(),
        _ => command
            .iter()
            .map(|word| quoted(word))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn quoted(word: &str) -> String {
    let is_plain = |letter: char| letter.is_ascii_alphanumeric() || "-_./=:@%+,".contains(letter);
    match !word.is_empty() && word.chars().all(is_plain) {
        true => word.to_owned(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

pub(super) fn read_item(item: Value) -> serde_json::Result<Item> {
    fn of<T: DeserializeOwned>(item: Value) -> serde_json::Result<T> {
        serde_json::from_value(item)
    }
    let kind = item["type"].as_str().unwrap_or_default().to_owned();
    Ok(match kind.as_str() {
        "UserMessage" => Item::Asked(joined(of::<Said>(item)?.content)),
        "AgentMessage" => {
            let said: Said = of(item)?;
            Item::Answered {
                ends_the_turn: said.phase.as_deref() != Some(COMMENTARY),
                text: joined(said.content),
            }
        }
        "CommandExecution" => of::<Ran>(item)?.into(),
        "FileChange" => of::<Changed>(item)?.into(),
        "McpToolCall" => of::<AskedAServer>(item)?.into(),
        "SubAgentActivity" => of::<WithASubagent>(item)?.into(),
        "Extension" => of::<Extension>(item)?.into(),
        "ContextCompaction" => Item::Compacted,
        "Reasoning" => Item::SaysNothing,
        _ => Item::Unknown,
    })
}

impl From<Ran> for Item {
    fn from(ran: Ran) -> Item {
        let source = ran.source.as_deref().unwrap_or_default();
        if NOT_A_CALL_OF_ITS_OWN.contains(&source) {
            return Item::SaysNothing;
        }
        Item::Called(Called {
            id: ran.id,
            tool: BASH_TOOL.to_owned(),
            input: json!({"command": as_typed(ran.command)}),
            folder: ran.cwd,
            status: ran.status,
            exit: ran.exit_code.filter(|code| *code >= 0),
            said: ran.aggregated_output.unwrap_or_default(),
        })
    }
}

impl From<Changed> for Item {
    fn from(changed: Changed) -> Item {
        let printed = [changed.stdout, changed.stderr];
        Item::Called(Called {
            id: changed.id,
            tool: EDIT.to_owned(),
            input: json!({"changes": changed.changes}),
            folder: None,
            status: changed.status,
            exit: None,
            said: printed.into_iter().flatten().collect(),
        })
    }
}

impl From<AskedAServer> for Item {
    fn from(asked: AskedAServer) -> Item {
        let told_of_an_error = asked
            .result
            .as_ref()
            .is_some_and(|told| told.is_error == Some(true));
        let status = match told_of_an_error {
            true => String::from("failed"),
            false => asked.status,
        };
        Item::Called(Called {
            id: asked.id,
            tool: format!("mcp__{}__{}", asked.server, asked.tool),
            input: asked.arguments,
            folder: None,
            status,
            exit: None,
            said: match (asked.error, asked.result) {
                (Some(error), _) => error.message,
                (None, Some(told)) => joined(told.content),
                (None, None) => String::new(),
            },
        })
    }
}

impl From<WithASubagent> for Item {
    fn from(activity: WithASubagent) -> Item {
        let tool = match activity.kind.as_str() {
            "started" => AGENT,
            "interacted" => SEND_MESSAGE,
            _ => return Item::SaysNothing,
        };
        Item::Called(Called {
            id: activity.id,
            tool: tool.to_owned(),
            input: json!({"thread": activity.agent_thread_id}),
            folder: None,
            status: COMPLETED.to_owned(),
            exit: None,
            said: String::new(),
        })
    }
}

impl From<Extension> for Item {
    fn from(extension: Extension) -> Item {
        if extension.kind != "web.search" {
            return Item::Unknown;
        }
        Item::Called(Called {
            id: extension.id,
            tool: WEB_SEARCH.to_owned(),
            input: json!({"query": extension.query}),
            folder: None,
            status: COMPLETED.to_owned(),
            exit: None,
            said: String::new(),
        })
    }
}

impl Called {
    pub(super) fn in_two(self, session_is_in: Option<&Path>) -> (What, What) {
        let folder = self.folder.as_deref().and_then(folder_in);
        let call = What::Call {
            id: Some(self.id.clone()),
            tool: self.tool,
            input: self.input,
            cwd: folder.or_else(|| session_is_in.map(Path::to_path_buf)),
        };
        let result = What::Result {
            call: Some(self.id),
            failed: self.status != COMPLETED,
            refused: self.status == DECLINED,
            refused_by_a_person: None,
            answers: None,
            exit: self.exit,
            left_running: None,
            said: self.said,
        };
        (call, result)
    }
}
