use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use wf::hook::sent_by_a_program;
use wf::report::BASH_TOOL;

use crate::event::What;

const PERSON: &str = "human";
const HEADLESS: &str = "sdk-cli";
const PROMPT: &str = "prompt";
pub(crate) const WRITTEN_BY_CLAUDE_CODE: &str = "<synthetic>";
pub const INTERRUPTED: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];
pub const REFUSED: &str = "The user doesn't want to proceed with this tool use.";
const REFUSED_TO_A_SUBAGENT: &str =
    "Permission for this tool use was denied. The tool use was rejected";
const PLAN_REFUSED: &str = "The agent proposed a plan that was rejected by the user.";
const REFUSED_SAYING: [&str; 2] = [
    "To tell you how to proceed, the user said:\n",
    "The user said:\n",
];
pub const CLOSED_BY_A_CHAT_MESSAGE: &str =
    "[From the app, not the user: a chat message closed these questions";
pub const FROM_THE_APP: &str = "[From the app, not the user: ";
pub const ASKED_FOR_ANOTHER_ROUND: &str =
    "The user asked for more questions before answering; this is a request for another round";
pub const WANTS_TO_CLARIFY: &str = "The user wants to clarify these questions.";
const WRITTEN_BY_THE_APP: [&str; 3] = [FROM_THE_APP, ASKED_FOR_ANOTHER_ROUND, WANTS_TO_CLARIFY];
const ADDED_AFTER_A_REASON: &str =
    "\n\nNote: The user's next message may contain a correction or preference.";
const STOPPED_WHILE_IT_RAN: &str = "this call was stopped while running, not refused before it ran";
const ADDED_BESIDE_A_MESSAGE: &[&str] =
    &["<system-reminder>", "<user-prompt-submit-hook>", "<ide_"];
const KEPT_BY_THE_APP: [&str; 3] = ["<local-command-", "<command-name>", "<bash-"];
const COMMAND_TAG: &str = "<command-";
const COMMAND_NAME: &str = "<command-name>";
const COMPACTED: &str = "compact_boundary";
const BEFORE_A_CALL: &str = "PreToolUse";
const PROVIDER_FAILED: &str = "api_error";
const STOPPED_FOR_A_CALL: &str = "tool_use";
const GOES_ON: [&str; 2] = [STOPPED_FOR_A_CALL, "pause_turn"];
const EXIT_CODE: &str = "Exit code ";
const NEVER_RAN: [&str; 5] = [
    REFUSED,
    "<tool_use_error>",
    "PreToolUse:",
    "Permission to use ",
    "This command requires approval",
];

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Line {
    User(User),
    Assistant(Assistant),
    Attachment(Attached),
    System(System),
    CostState(CostState),
    #[serde(
        rename = "mode",
        alias = "agent-name",
        alias = "ai-title",
        alias = "api-request",
        alias = "api-request-blob",
        alias = "api-request-route",
        alias = "api-request-shape",
        alias = "atis-latch",
        alias = "call-started",
        alias = "custom-title",
        alias = "data-flow-records",
        alias = "derived-from",
        alias = "file-history-snapshot",
        alias = "last-prompt",
        alias = "permission-mode",
        alias = "pr-link",
        alias = "progress",
        alias = "queue-operation",
        alias = "session-owner",
        alias = "summary",
        alias = "tools-used"
    )]
    HoldsNoFact,
    #[serde(other)]
    Other,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Head {
    pub uuid: String,
    pub session_id: String,
    pub timestamp: Timestamp,
    #[serde(default)]
    pub is_sidechain: bool,
    pub agent_id: Option<String>,
    #[serde(default)]
    is_meta: bool,
    entrypoint: Option<String>,
    pub cwd: Option<PathBuf>,
    pub git_branch: Option<String>,
    forked_from: Option<IgnoredAny>,
    pub version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostState {
    #[serde(default)]
    model_usage: Value,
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
    tool_use_result: Option<AboutResult>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AboutResult {
    Shell(ShellRan),
    Questions(QuestionsAnswered),
    Other(IgnoredAny),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuestionsAnswered {
    #[serde(rename = "questions")]
    _questions: Vec<IgnoredAny>,
    answers: HashMap<String, String>,
    response: Option<String>,
    annotations: Option<HashMap<String, Annotation>>,
    afk_timeout_ms: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Annotation {
    notes: Option<String>,
    unanswered: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonsAnswers {
    pub to_each: HashMap<String, String>,
    pub notes: HashMap<String, String>,
    pub why_unanswered: HashMap<String, String>,
    pub typed_instead: Option<String>,
    pub ran_out_of_time: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedByAPerson {
    pub reason: Option<String>,
}

pub fn was_stopped_while_it_ran(said: &str) -> bool {
    said.contains(STOPPED_WHILE_IT_RAN)
}

impl RefusedByAPerson {
    fn in_words(said: &str) -> Option<RefusedByAPerson> {
        let how = [REFUSED, REFUSED_TO_A_SUBAGENT, PLAN_REFUSED]
            .iter()
            .find_map(|start| said.strip_prefix(start))?;
        let reason = REFUSED_SAYING
            .iter()
            .filter_map(|saying| how.split_once(saying))
            .min_by_key(|(before, _)| before.len())
            .map(|(_, reason)| reason);
        if reason.is_none() && was_stopped_while_it_ran(how) {
            return None;
        }
        let reason = reason
            .map(|reason| {
                reason
                    .rsplit_once(ADDED_AFTER_A_REASON)
                    .map_or(reason, |(typed, _)| typed)
            })
            .filter(|reason| !reason.trim().is_empty())
            .map(str::to_owned);
        Some(RefusedByAPerson { reason })
    }
}

impl QuestionsAnswered {
    fn by_the_person(&self) -> PersonsAnswers {
        let about = |of: fn(&Annotation) -> Option<&String>| {
            self.annotations
                .iter()
                .flatten()
                .filter_map(|(question, about)| Some((question.clone(), of(about)?.clone())))
                .collect()
        };
        PersonsAnswers {
            to_each: self.answers.clone(),
            notes: about(|about| about.notes.as_ref()),
            why_unanswered: about(|about| about.unanswered.as_ref()),
            typed_instead: self.response.clone(),
            ran_out_of_time: self.afk_timeout_ms.is_some(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellRan {
    interrupted: bool,
    background_task_id: Option<String>,
    return_code_interpretation: Option<String>,
    exit_meaning: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct System {
    #[serde(flatten)]
    pub head: Head,
    subtype: Option<String>,
    compact_metadata: Option<AboutCompaction>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AboutCompaction {
    pre_tokens: Option<u64>,
    post_tokens: Option<u64>,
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
#[serde(rename_all = "camelCase")]
pub struct Assistant {
    #[serde(flatten)]
    pub head: Head,
    message: AssistantMessage,
    #[serde(default)]
    is_api_error_message: bool,
}

#[derive(Deserialize)]
struct AssistantMessage {
    id: Option<String>,
    model: Option<String>,
    content: Content,
    stop_reason: Option<String>,
    usage: Option<Usage>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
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
    SkillListing(SkillsListed),
    #[serde(rename_all = "camelCase")]
    AgentListingDelta {
        #[serde(default)]
        added_types: Value,
    },
    HookSuccess(HookRan),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct SkillsListed {
    #[serde(default)]
    names: Value,
    #[serde(default)]
    content: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToldOf {
    pub skills: BTreeSet<String>,
    pub agents: BTreeSet<String>,
}

fn texts_in(list: &Value) -> Option<BTreeSet<String>> {
    let texts = list.as_array()?.iter().filter_map(Value::as_str);
    Some(texts.map(str::to_owned).collect())
}

impl SkillsListed {
    fn skills(&self) -> BTreeSet<String> {
        texts_in(&self.names).unwrap_or_else(|| {
            let lines = self.content.as_str().unwrap_or_default().lines();
            lines
                .filter_map(|line| Some(line.strip_prefix("- ")?.split(": ").next()?.to_owned()))
                .collect()
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookRan {
    hook_event: Option<String>,
    #[serde(rename = "toolUseID")]
    call: Option<String>,
    command: Option<String>,
    duration_ms: Option<f64>,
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
        id: Option<String>,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: Option<String>,
        is_error: Option<bool>,
        content: Option<Content>,
    },
    #[serde(
        rename = "thinking",
        alias = "document",
        alias = "image",
        alias = "redacted_thinking"
    )]
    HoldsNoFact,
    #[serde(other)]
    Other,
}

impl Line {
    pub fn head(&self) -> Option<&Head> {
        match self {
            Line::User(user) => Some(&user.head),
            Line::Assistant(assistant) => Some(&assistant.head),
            Line::Attachment(attached) => Some(&attached.head),
            Line::System(system) => Some(&system.head),
            Line::CostState(_) | Line::HoldsNoFact | Line::Other => None,
        }
    }

    pub(crate) fn has_a_new_kind_of_block(&self) -> bool {
        match self {
            Line::User(user) => user.message.content.has_a_new_kind_of_block(),
            Line::Assistant(assistant) => assistant.has_a_new_kind_of_block(),
            _ => false,
        }
    }
}

pub(crate) fn is_a_kind_of_block_read_here(kind: &str) -> bool {
    serde_json::from_value::<Block>(json!({
        "type": kind, "text": "", "name": "", "input": null
    }))
    .is_ok_and(|block| !matches!(block, Block::Other))
}

impl Content {
    fn blocks(&self) -> &[Block] {
        match self {
            Content::Text(_) => &[],
            Content::Blocks(blocks) => blocks,
        }
    }

    fn has_a_new_kind_of_block(&self) -> bool {
        self.blocks()
            .iter()
            .any(|block| matches!(block, Block::Other))
    }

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

    fn message(&self) -> String {
        self.texts()
            .into_iter()
            .filter_map(after_what_was_added)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn typed(&self) -> Option<String> {
        let message = self.message();
        if message.trim().is_empty() || sent_by_a_program(&message) || was_kept_by_the_app(&message)
        {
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
                is_error: Some(true),
                content: Some(content),
                ..
            } => RefusedByAPerson::in_words(&content.texts().join("\n"))?
                .reason
                .filter(|reason| !was_written_by_the_app(reason)),
            _ => None,
        })
    }
}

impl Head {
    pub fn is_copied_from_another_session(&self) -> bool {
        self.forked_from.is_some()
    }

    pub fn headless(&self) -> Option<bool> {
        Some(self.entrypoint.as_deref()? == HEADLESS)
    }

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

pub struct Answered {
    pub call: Option<String>,
    pub failed: bool,
    pub refused: bool,
    pub refused_by_a_person: Option<RefusedByAPerson>,
    pub answers: Option<PersonsAnswers>,
    pub exit: Option<i32>,
    pub left_running: Option<String>,
    pub said: String,
}

impl User {
    pub(crate) fn holds_only_new_kinds_of_block(&self) -> bool {
        let blocks = self.message.content.blocks();
        !blocks.is_empty() && blocks.iter().all(|block| matches!(block, Block::Other))
    }

    pub fn answers(&self) -> impl Iterator<Item = Answered> {
        let blocks = self.message.content.blocks();
        blocks.iter().filter_map(|block| match block {
            Block::ToolResult {
                tool_use_id,
                is_error,
                content,
            } => {
                let failed = *is_error == Some(true);
                let said = content
                    .as_ref()
                    .map(|content| content.texts().join("\n"))
                    .unwrap_or_default();
                let exit = if failed {
                    exit_code_in(&said)
                } else {
                    self.ran_to_its_end().then_some(0)
                };
                Some(Answered {
                    call: tool_use_id.clone(),
                    failed,
                    refused: failed && starts_with_any(&said, &NEVER_RAN),
                    refused_by_a_person: failed
                        .then(|| RefusedByAPerson::in_words(&said))
                        .flatten(),
                    answers: self.answers_of_the_person(),
                    exit,
                    left_running: self.left_running(),
                    said,
                })
            }
            _ => None,
        })
    }

    fn ran_to_its_end(&self) -> bool {
        matches!(
            &self.tool_use_result,
            Some(AboutResult::Shell(ShellRan {
                interrupted: false,
                background_task_id: None,
                return_code_interpretation: None,
                exit_meaning: None,
            }))
        )
    }

    fn answers_of_the_person(&self) -> Option<PersonsAnswers> {
        match &self.tool_use_result {
            Some(AboutResult::Questions(answered)) => Some(answered.by_the_person()),
            _ => None,
        }
    }

    fn left_running(&self) -> Option<String> {
        match &self.tool_use_result {
            Some(AboutResult::Shell(ran)) => ran.background_task_id.clone(),
            _ => None,
        }
    }

    pub fn words(&self) -> String {
        self.typed()
            .unwrap_or_else(|| self.message.content.message())
    }

    pub fn sender(&self) -> Option<Sender> {
        if self.is_compact_summary {
            return None;
        }
        if self.typed().is_some() {
            return Some(Sender::Person);
        }
        let message = self.message.content.message();
        if message.trim().is_empty() {
            None
        } else if self.head.is_meta || was_kept_by_the_app(&message) {
            Some(Sender::App)
        } else {
            Some(Sender::Program)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    Person,
    Program,
    App,
}

impl System {
    pub fn compacts(&self) -> bool {
        self.subtype.as_deref() == Some(COMPACTED)
    }

    pub fn tokens_before_it_compacted(&self) -> Option<u64> {
        self.compact_metadata.as_ref()?.pre_tokens
    }

    pub fn tokens_after_it_compacted(&self) -> Option<u64> {
        self.compact_metadata.as_ref()?.post_tokens
    }

    pub fn tells_of_a_provider_error(&self) -> bool {
        self.subtype.as_deref() == Some(PROVIDER_FAILED)
    }
}

impl Attached {
    pub(crate) fn told_of(&self) -> Option<ToldOf> {
        match &self.attachment {
            Attachment::SkillListing(listed) => Some(ToldOf {
                skills: listed.skills(),
                ..ToldOf::default()
            }),
            Attachment::AgentListingDelta { added_types } => Some(ToldOf {
                agents: texts_in(added_types).unwrap_or_default(),
                ..ToldOf::default()
            }),
            _ => None,
        }
    }

    pub(crate) fn hook_before_a_call(&self) -> Option<What> {
        let Attachment::HookSuccess(ran) = &self.attachment else {
            return None;
        };
        (ran.hook_event.as_deref() == Some(BEFORE_A_CALL)).then_some(())?;
        Some(What::HookAnswered {
            call: ran.call.clone(),
            command: ran.command.clone()?,
            took: SignedDuration::try_from_secs_f64(ran.duration_ms? / 1000.0).ok()?,
        })
    }

    pub fn sender(&self) -> Option<Sender> {
        let Attachment::QueuedCommand(queued) = &self.attachment else {
            return None;
        };
        Some(if self.typed().is_some() {
            Sender::Person
        } else if queued.is_meta || self.head.is_meta {
            Sender::App
        } else {
            Sender::Program
        })
    }

    pub fn words(&self) -> String {
        match &self.attachment {
            Attachment::QueuedCommand(queued) => {
                self.typed().unwrap_or_else(|| queued.prompt.message())
            }
            _ => String::new(),
        }
    }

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

pub fn skill_called_for_in(message: &str) -> Option<&str> {
    let message = message.trim_start();
    let named_by_the_app = message
        .split_once(COMMAND_NAME)
        .filter(|_| message.starts_with(COMMAND_TAG));
    let called = named_by_the_app
        .map_or(message, |(_, after)| after)
        .strip_prefix('/')?;
    called
        .split(|letter: char| letter.is_whitespace() || letter == '<')
        .next()
        .filter(|name| !name.is_empty())
}

pub enum Said {
    Text(String),
    Call {
        id: Option<String>,
        tool: String,
        input: Value,
    },
}

impl CostState {
    pub fn total(&self) -> Option<Usage> {
        let of_each_model = self.model_usage.as_object()?;
        let sum = |name: &str| {
            of_each_model
                .values()
                .map(|used| used[name].as_u64())
                .sum::<Option<u64>>()
        };
        Some(Usage {
            input_tokens: sum("inputTokens"),
            cache_creation_input_tokens: sum("cacheCreationInputTokens"),
            cache_read_input_tokens: sum("cacheReadInputTokens"),
            output_tokens: sum("outputTokens"),
        })
    }
}

pub(crate) struct CallMade<'a> {
    pub id: Option<&'a str>,
    pub is_a_shell_call_without_a_command: bool,
}

impl Assistant {
    pub fn is_a_provider_error(&self) -> bool {
        self.is_api_error_message
    }

    pub fn reply(&self) -> Option<&str> {
        self.message.id.as_deref()
    }

    pub fn model(&self) -> Option<&str> {
        self.message.model.as_deref()
    }

    pub fn usage(&self) -> Option<&Usage> {
        self.message.usage.as_ref()
    }

    pub fn has_its_last_count(&self) -> bool {
        self.message.stop_reason.is_some()
    }

    pub fn ends_the_turn(&self) -> bool {
        self.message
            .stop_reason
            .as_deref()
            .is_none_or(|reason| !GOES_ON.contains(&reason))
    }

    pub(crate) fn stopped_for_a_call(&self) -> bool {
        self.message.stop_reason.as_deref() == Some(STOPPED_FOR_A_CALL)
    }

    pub(crate) fn has_a_new_kind_of_block(&self) -> bool {
        self.message.content.has_a_new_kind_of_block()
    }

    pub(crate) fn says_nothing(&self) -> bool {
        matches!(&self.message.content, Content::Blocks(blocks) if blocks.is_empty())
    }

    pub(crate) fn has_words_or_calls(&self) -> bool {
        match &self.message.content {
            Content::Text(_) => true,
            Content::Blocks(blocks) => blocks
                .iter()
                .any(|block| matches!(block, Block::Text { .. } | Block::ToolUse { .. })),
        }
    }

    pub(crate) fn calls_made(&self) -> impl Iterator<Item = CallMade<'_>> {
        let blocks = self.message.content.blocks();
        blocks.iter().filter_map(|block| match block {
            Block::ToolUse { id, name, input } => Some(CallMade {
                id: id.as_deref(),
                is_a_shell_call_without_a_command: name == BASH_TOOL
                    && !input["command"].is_string(),
            }),
            _ => None,
        })
    }

    pub fn into_said(self) -> Vec<Said> {
        let blocks = match self.message.content {
            Content::Text(text) => vec![Block::Text { text }],
            Content::Blocks(blocks) => blocks,
        };
        blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Text { text } => (!text.trim().is_empty()).then_some(Said::Text(text)),
                Block::ToolUse { id, name, input } => Some(Said::Call {
                    id,
                    tool: name,
                    input,
                }),
                _ => None,
            })
            .collect()
    }

    pub fn is_a_turn(&self) -> bool {
        self.message.model.as_deref() != Some(WRITTEN_BY_CLAUDE_CODE)
    }

    pub fn into_calls(self) -> impl Iterator<Item = (String, Value)> {
        let blocks = match self.message.content {
            Content::Text(_) => Vec::new(),
            Content::Blocks(blocks) => blocks,
        };
        blocks.into_iter().filter_map(|block| match block {
            Block::ToolUse { name, input, .. } => Some((name, input)),
            _ => None,
        })
    }
}

fn exit_code_in(said: &str) -> Option<i32> {
    let code = said.strip_prefix(EXIT_CODE)?;
    let end = code
        .find(|letter: char| !letter.is_ascii_digit())
        .unwrap_or(code.len());
    code[..end].parse().ok()
}

fn from_a_person(origin: Option<&Origin>) -> bool {
    origin.is_none_or(|origin| origin.kind == PERSON)
}

pub(crate) fn was_kept_by_the_app(message: &str) -> bool {
    starts_with_any(message, &KEPT_BY_THE_APP)
}

pub(crate) fn was_written_by_the_app(reason: &str) -> bool {
    starts_with_any(reason, &WRITTEN_BY_THE_APP)
}

fn starts_with_any(text: &str, prefixes: &[&str]) -> bool {
    let text = text.trim_start();
    prefixes.iter().any(|prefix| text.starts_with(prefix))
}

fn after_what_was_added(text: &str) -> Option<&str> {
    let mut rest = text;
    while starts_with_any(rest, ADDED_BESIDE_A_MESSAGE) {
        let (name, _) = rest.trim_start().strip_prefix('<')?.split_once('>')?;
        let (_, after) = rest.split_once(&format!("</{name}>"))?;
        if after.trim().is_empty() {
            return None;
        }
        rest = after.trim_start();
    }
    Some(rest)
}

fn skill_as_typed(message: &str) -> Option<String> {
    if !message.starts_with("<command-message>") {
        return None;
    }
    let name = between(message, "<command-name>", "</command-name>")?;
    let args = between(message, "<command-args>", "</command-args>").unwrap_or_default();
    Some(format!("{name} {args}").trim_end().to_owned())
}

pub(crate) fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, after) = text.split_once(open)?;
    after.rsplit_once(close).map(|(inside, _)| inside)
}
