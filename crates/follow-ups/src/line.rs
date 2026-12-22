use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

const PERSON: &str = "human";
const HEADLESS: &str = "sdk-cli";
const PROMPT: &str = "prompt";
const WRITTEN_BY_CLAUDE_CODE: &str = "<synthetic>";
const INTERRUPTED: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];
const REFUSED: &str = "The user doesn't want to proceed with this tool use.";
const REFUSED_SAYING: &str = "To tell you how to proceed, the user said:\n";
const ADDED_BESIDE_A_MESSAGE: [&str; 2] = ["<system-reminder>", "<ide_"];
const SENT_BY_A_PROGRAM: [&str; 7] = [
    "[T3 Code: ",
    "Delegated task node:",
    "<task-notification>",
    "<teammate-message",
    "<local-command-",
    "<command-name>",
    "<bash-",
];

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Line {
    User(User),
    Assistant(Assistant),
    Attachment(Attached),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    pub uuid: String,
    pub session_id: String,
    pub timestamp: Timestamp,
    #[serde(default)]
    pub is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    entrypoint: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    #[serde(flatten)]
    pub head: Head,
    message: UserMessage,
    #[serde(default)]
    is_compact_summary: bool,
    origin: Option<Origin>,
}

#[derive(Deserialize)]
struct UserMessage {
    content: Content,
}

#[derive(Deserialize)]
struct Origin {
    kind: String,
}

#[derive(Deserialize)]
pub struct Assistant {
    #[serde(flatten)]
    pub head: Head,
    message: AssistantMessage,
}

#[derive(Deserialize)]
struct AssistantMessage {
    model: Option<String>,
    content: Content,
}

#[derive(Deserialize)]
pub struct Attached {
    #[serde(flatten)]
    pub head: Head,
    attachment: Attachment,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Attachment {
    QueuedCommand(Queued),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Queued {
    prompt: Content,
    command_mode: Option<String>,
    #[serde(default)]
    is_meta: bool,
    origin: Option<Origin>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        name: String,
        input: Value,
    },
    ToolResult {
        #[serde(default)]
        is_error: bool,
        content: Option<Content>,
    },
    #[serde(other)]
    Other,
}

impl Content {
    fn texts(&self) -> Vec<&str> {
        match self {
            Content::Text(text) => vec![text],
            Content::Blocks(blocks) => blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
        }
    }

    fn typed(&self) -> Option<String> {
        let message = self
            .texts()
            .into_iter()
            .filter(|text| !starts_with_any(text, &ADDED_BESIDE_A_MESSAGE))
            .collect::<Vec<_>>()
            .join("\n");
        if message.trim().is_empty() || starts_with_any(&message, &SENT_BY_A_PROGRAM) {
            return None;
        }
        Some(skill_as_typed(&message).unwrap_or(message))
    }

    fn reason_given_for_a_refusal(&self) -> Option<String> {
        let Content::Blocks(blocks) = self else {
            return None;
        };
        blocks.iter().find_map(|block| match block {
            Block::ToolResult {
                is_error: true,
                content: Some(content),
            } => {
                let answer = content.texts().join("\n");
                let (_, reason) = answer.strip_prefix(REFUSED)?.split_once(REFUSED_SAYING)?;
                (!reason.trim().is_empty()).then(|| reason.to_owned())
            }
            _ => None,
        })
    }
}

impl Head {
    fn is_from_a_program(&self) -> bool {
        self.is_meta || self.entrypoint.as_deref() == Some(HEADLESS)
    }
}

impl User {
    pub fn interrupts(&self) -> bool {
        self.message
            .content
            .texts()
            .iter()
            .any(|text| INTERRUPTED.contains(&text.trim()))
    }

    pub fn typed(&self) -> Option<String> {
        if self.head.is_from_a_program()
            || self.is_compact_summary
            || !from_a_person(self.origin.as_ref())
        {
            return None;
        }
        self.message
            .content
            .reason_given_for_a_refusal()
            .or_else(|| self.message.content.typed())
    }
}

impl Attached {
    pub fn typed(&self) -> Option<String> {
        let Attachment::QueuedCommand(queued) = &self.attachment else {
            return None;
        };
        if self.head.is_from_a_program()
            || queued.is_meta
            || queued.command_mode.as_deref() != Some(PROMPT)
            || !from_a_person(queued.origin.as_ref())
        {
            return None;
        }
        queued.prompt.typed()
    }
}

impl Assistant {
    pub fn is_a_turn(&self) -> bool {
        self.message.model.as_deref() != Some(WRITTEN_BY_CLAUDE_CODE)
    }

    pub fn into_calls(self) -> impl Iterator<Item = (String, Value)> {
        let blocks = match self.message.content {
            Content::Text(_) => Vec::new(),
            Content::Blocks(blocks) => blocks,
        };
        blocks.into_iter().filter_map(|block| match block {
            Block::ToolUse { name, input } => Some((name, input)),
            _ => None,
        })
    }
}

fn from_a_person(origin: Option<&Origin>) -> bool {
    origin.is_none_or(|origin| origin.kind == PERSON)
}

fn starts_with_any(text: &str, prefixes: &[&str]) -> bool {
    let text = text.trim_start();
    prefixes.iter().any(|prefix| text.starts_with(prefix))
}

fn skill_as_typed(message: &str) -> Option<String> {
    if !message.starts_with("<command-message>") {
        return None;
    }
    let name = between(message, "<command-name>", "</command-name>")?;
    let args = between(message, "<command-args>", "</command-args>").unwrap_or_default();
    Some(format!("{name} {args}").trim_end().to_owned())
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, after) = text.split_once(open)?;
    after.rsplit_once(close).map(|(inside, _)| inside)
}
