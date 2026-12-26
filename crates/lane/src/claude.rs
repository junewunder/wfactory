use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::call_refused::CallRefused;
use crate::git::{Tool, ran_with_limit};
use crate::latest_call::{CallsMade, LatestCall, events_at_the_end};
use crate::lost_tools;
use crate::session::{
    SessionEnv, SessionStart, ToolCall, Transcript, Worker, WorkerChoice, shell_join,
};
use crate::session_entries::{SaidOrDid, SessionEntry, unless_blank};
use crate::sign_in::WorkerSignIn;
use crate::tools::{TOOLS_SERVER, all_served_tools};
use crate::usage::{RateLimits, Window, WindowName, used_percent};
use tracker::Effort;

pub(crate) const SHELL_TOOL: &str = "Bash";
pub const TOOL_INPUT_CHARS: usize = 300;
pub const BASH_COMMAND_CHARS: usize = 2000;
pub const ALLOWED_TOOLS: [&str; 5] = ["Read", "Edit", "Write", "Glob", "Grep"];
pub const READ_TOOLS: [&str; 3] = ["Read", "Glob", "Grep"];
pub const PROJECTS_DIR: &str = "projects";
pub const TRANSCRIPT_EXTENSION: &str = "jsonl";
pub const CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";
pub const LIMIT_WORDS_CHARS: usize = 300;
pub const LIMIT_PHRASES: [&str; 5] = [
    "usage limit",
    "session limit",
    "rate limit",
    "rate_limit",
    "hit your limit",
];
pub const AUTHENTICATION_FAILED: &str = "authentication_failed";
pub const CLAUDE_SIGN_IN_ENV: [&str; 8] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_VERTEX",
    CONFIG_DIR_VAR,
];
const SIGN_IN_ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
pub const OUTAGE_OPENINGS: [&str; 21] = [
    "overloaded",
    "repeated 529",
    "server error mid-response",
    "unable to connect to api",
    "connection to the api was lost (",
    "connection refused — ",
    "can't reach the api server — ",
    "no internet route — ",
    "couldn't connect through your proxy (",
    "connection dropped (",
    "connection lost before a response was produced",
    "connection lost mid-response",
    "connection closed mid-response",
    "socket is closed",
    "request timed out",
    "no response from api",
    "stream idle timeout",
    "the response stalled before a response was produced",
    "the response stopped arriving",
    "response stalled mid-stream",
    "part of the response never arrived",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    AcceptEdits,
    Auto,
    ReadOnly,
}

impl PermissionMode {
    pub fn name(self) -> &'static str {
        match self {
            PermissionMode::AcceptEdits => "accept_edits",
            PermissionMode::Auto => "auto",
            PermissionMode::ReadOnly => "read_only",
        }
    }

    pub fn flag(self) -> &'static str {
        match self {
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Auto => "auto",
            PermissionMode::ReadOnly => "dontAsk",
        }
    }
}

pub fn project_dir_name(workspace: &Path) -> String {
    workspace
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn default_projects_dir() -> Option<PathBuf> {
    projects_dir(|name| std::env::var_os(name).map(PathBuf::from))
}

pub(crate) fn projects_dir(vars: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    vars(CONFIG_DIR_VAR)
        .or_else(|| vars("HOME").map(|home| home.join(".claude")))
        .map(|dir| dir.join(PROJECTS_DIR))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeCode {
    pub model: String,
    pub effort: Option<Effort>,
    pub permission_mode: Option<PermissionMode>,
    pub settings: Option<String>,
    pub extra_args: Vec<String>,
    pub projects_dir: Option<PathBuf>,
    pub pins_model: bool,
}

impl ClaudeCode {
    pub fn new(model: &str) -> ClaudeCode {
        ClaudeCode {
            model: model.to_owned(),
            effort: None,
            permission_mode: None,
            settings: None,
            extra_args: Vec::new(),
            projects_dir: default_projects_dir(),
            pins_model: false,
        }
    }

    pub fn effort(mut self, effort: Effort) -> ClaudeCode {
        self.effort = Some(effort);
        self
    }

    pub fn pin_model(mut self) -> ClaudeCode {
        self.pins_model = true;
        self
    }

    pub fn permission_mode(mut self, mode: PermissionMode) -> ClaudeCode {
        self.permission_mode = Some(mode);
        self
    }

    pub fn settings(mut self, path_in_work_tree: &str) -> ClaudeCode {
        self.settings = Some(path_in_work_tree.to_owned());
        self
    }

    fn model_for<'a>(&'a self, choice: &'a WorkerChoice) -> &'a str {
        choice.model.as_deref().unwrap_or(&self.model)
    }

    fn mode_for(&self, choice: &WorkerChoice) -> PermissionMode {
        choice
            .permission_mode
            .or(self.permission_mode)
            .unwrap_or_default()
    }

    pub fn transcript(&self, id: &str, workspace: &Path) -> Option<PathBuf> {
        self.projects_dir.as_ref().map(|dir| {
            dir.join(project_dir_name(workspace))
                .join(format!("{id}.jsonl"))
        })
    }
}

pub(crate) fn legacy_claude_command(command: &[String]) -> bool {
    command
        .get(..3)
        .is_some_and(|args| args == ["claude", "-p", "--model"])
        && command
            .get(4..6)
            .is_some_and(|flags| flags == ["--output-format", "stream-json"])
}

fn sign_in_answered(stdout: &str) -> Option<WorkerSignIn> {
    let answer: Value = serde_json::from_str(stdout).ok()?;
    Some(WorkerSignIn {
        signed_in: answer["loggedIn"].as_bool()?,
        ends_at: answer["loginExpiresAt"]
            .as_str()
            .and_then(|at| at.parse().ok()),
    })
}

const PROGRAM: &str = "claude";

impl Worker for ClaudeCode {
    fn accepts_legacy_step(&self, command: Option<&[String]>, _finished: bool) -> bool {
        command.is_none_or(legacy_claude_command)
    }

    fn plan(&self) -> Option<crate::Plan> {
        Some(crate::Plan::Claude)
    }
    fn program(&self) -> Option<&str> {
        Some(PROGRAM)
    }
    fn sign_in(&self, dir: &Path, lanes_env: &BTreeMap<String, String>) -> Option<WorkerSignIn> {
        let mut args: Vec<&str> = CLAUDE_SIGN_IN_ENV
            .into_iter()
            .filter(|name| !lanes_env.contains_key(*name))
            .flat_map(|name| ["-u", name])
            .collect();
        args.extend([PROGRAM, "auth", "status", "--json"]);
        let env: Vec<(&str, &str)> = lanes_env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let ran = ran_with_limit(
            Tool::given_no_words(Path::new("env")),
            dir,
            &args,
            SIGN_IN_ANSWER_LIMIT,
            &env,
        );
        let sign_in = ran
            .as_ref()
            .ok()
            .and_then(|ran| sign_in_answered(&ran.stdout));
        if sign_in.is_none() {
            tracing::warn!(
                name: "claude.sign_in_unread",
                code = ran.as_ref().ok().and_then(|ran| ran.code),
                why = ran.as_ref().err().map(ToString::to_string),
                "claude.sign_in_unread"
            );
        }
        sign_in
    }
    fn provider(&self) -> &str {
        "claude"
    }
    fn asked_model<'a>(&'a self, choice: &'a WorkerChoice) -> Option<&'a str> {
        Some(self.model_for(choice))
    }
    fn pinned_model(&self) -> Option<&str> {
        self.pins_model.then_some(self.model.as_str())
    }
    fn asked_effort(&self, choice: &WorkerChoice) -> Option<Effort> {
        choice.effort.or(self.effort)
    }
    fn asked_permission_mode(&self, choice: &WorkerChoice) -> Option<PermissionMode> {
        Some(self.mode_for(choice))
    }
    fn leaves_permission_mode_to_wf(&self) -> bool {
        self.permission_mode.is_none()
    }
    fn sets_without_showing(&self) -> Vec<&'static str> {
        [
            (self.settings.is_some(), "settings"),
            (!self.extra_args.is_empty(), "extra arguments"),
        ]
        .into_iter()
        .filter_map(|(set, name)| set.then_some(name))
        .collect()
    }
    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        let model = self.model_for(&env.choice);
        let mode = self.mode_for(&env.choice);
        let read_only = mode == PermissionMode::ReadOnly;
        let mut argv: Vec<String> = [
            PROGRAM,
            "-p",
            "--model",
            model,
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            mode.flag(),
        ]
        .into_iter()
        .map(String::from)
        .collect();
        if let Some(effort) = self.asked_effort(&env.choice) {
            argv.extend(["--effort", effort.name()].map(String::from));
        }
        match &env.session {
            SessionStart::Fresh { id } => argv.extend([String::from("--session-id"), id.clone()]),
            SessionStart::Continues { id } => argv.extend([String::from("--resume"), id.clone()]),
        }
        if let Some(settings) = self.settings.as_ref().filter(|_| !read_only) {
            argv.push(String::from("--settings"));
            argv.push(settings.clone());
        }
        argv.extend(self.extra_args.iter().cloned());
        if read_only {
            let mut tools = READ_TOOLS.join(",");
            if env.tools_command.is_none() {
                tools.push_str(",Bash");
            }
            argv.push(String::from("--tools"));
            argv.push(tools);
        }
        if let Some(tools_command) = &env.tools_command {
            argv.push(String::from("--strict-mcp-config"));
            argv.push(String::from("--mcp-config"));
            argv.push(mcp_config(tools_command).to_string());
        } else if read_only {
            argv.push(String::from("--strict-mcp-config"));
        }
        argv.push(String::from("--allowedTools"));
        if read_only {
            argv.extend(READ_TOOLS.into_iter().map(String::from));
        } else {
            argv.extend(ALLOWED_TOOLS.into_iter().map(String::from));
        }
        if env.tools_command.is_some() {
            argv.push(all_served_tools());
        } else {
            argv.push(format!("Bash({}:*)", shell_join(&env.submit_command)));
        }
        if !read_only {
            if env.tools_command.is_some() {
                argv.push(format!("Bash({}:*)", shell_join(&env.submit_command)));
            }
            argv.extend(
                env.may_run
                    .iter()
                    .map(|check| format!("Bash({})", shell_join(&check.command))),
            );
        }
        argv.push(String::from("--"));
        argv.push(prompt.to_owned());
        Ok(argv)
    }

    fn can_continue(&self, id: &str, workspace: &Path) -> Result<(), String> {
        let transcript = self.transcript(id, workspace).ok_or_else(|| {
            String::from("no Claude Code config folder to find its transcript in")
        })?;
        match transcript.is_file() {
            true => Ok(()),
            false => Err(format!("its transcript {} is gone", transcript.display())),
        }
    }

    fn read(&self, output: &Path) -> Transcript {
        std::fs::read(output)
            .map(|bytes| parse_stream_json(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default()
    }

    fn entries_on(&self, line: &str) -> Result<Vec<SessionEntry>, String> {
        Ok(serde_json::from_str::<Value>(line)
            .map(|line| entries_of(&line))
            .unwrap_or_default())
    }

    fn hear(&self, line: &str, open_calls: &mut BTreeSet<String>) {
        follow_tool_calls(line, open_calls);
    }

    fn latest_call(&self, output: &Path) -> Option<LatestCall> {
        latest_stream_json_call(output)
    }

    fn rate_limits(&self, line: &str) -> RateLimits {
        serde_json::from_str::<Value>(line)
            .map(|value| rate_limits_of(&value))
            .unwrap_or_default()
    }

    fn follows_tool_calls(&self) -> bool {
        true
    }

    fn speaks_mcp(&self) -> bool {
        true
    }
}

pub fn follow_tool_calls(line: &str, open_calls: &mut BTreeSet<String>) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let blocks = value["message"]["content"].as_array().into_iter().flatten();
    for block in blocks {
        match (value["type"].as_str(), block["type"].as_str()) {
            (Some("assistant"), Some("tool_use")) => {
                if let Some(id) = block["id"].as_str() {
                    open_calls.insert(id.to_owned());
                }
            }
            (Some("user"), Some("tool_result")) => {
                if let Some(id) = block["tool_use_id"].as_str() {
                    open_calls.remove(id);
                }
            }
            _ => {}
        }
    }
}

pub fn latest_stream_json_call(output: &Path) -> Option<LatestCall> {
    let mut made = CallsMade::default();
    for event in events_at_the_end(output) {
        let at = event["timestamp"].as_str().and_then(|at| at.parse().ok());
        let blocks = event["message"]["content"].as_array().into_iter().flatten();
        match event["type"].as_str() {
            Some("assistant") => {
                let ids = blocks
                    .filter(|block| block["type"] == "tool_use")
                    .map(|block| block["id"].as_str());
                for (id, call) in ids.zip(tool_calls_on(&event)) {
                    made.opened(id, call, at);
                }
            }
            Some("user") => {
                for id in blocks.filter_map(|block| block["tool_use_id"].as_str()) {
                    made.ended(id);
                }
            }
            _ => {}
        }
    }
    made.latest()
}

fn window_of(value: &Value) -> Option<Window> {
    Some(Window {
        used_percent: used_percent(value["utilization"].as_f64()?)?,
        resets_at: jiff::Timestamp::from_second(value["resetsAt"].as_i64()?).ok()?,
        refused: value["status"] == "rejected",
    })
}

pub fn rate_limits_of(value: &Value) -> RateLimits {
    let mut limits = RateLimits::default();
    if value["type"] != "rate_limit_event" {
        return limits;
    }
    let info = &value["rate_limit_info"];
    for (name, window) in info["unifiedWindows"].as_object().into_iter().flatten() {
        if let (Some(name), Some(window)) = (WindowName::of(name), window_of(window)) {
            limits.set(name, window);
        }
    }
    if info["status"] == "rejected"
        && let Some(name) = info["rateLimitType"].as_str().and_then(WindowName::of)
        && let Some(resets_at) = info["resetsAt"]
            .as_i64()
            .and_then(|at| jiff::Timestamp::from_second(at).ok())
    {
        let known = match name {
            WindowName::FiveHour => limits.five_hour,
            WindowName::SevenDay => limits.seven_day,
        };
        limits.set(
            name,
            Window {
                used_percent: known.map_or(100, |window| window.used_percent.max(100)),
                resets_at,
                refused: true,
            },
        );
    }
    limits
}

fn names_a_limit(text: &str) -> bool {
    let lower = text.to_lowercase();
    LIMIT_PHRASES.iter().any(|phrase| lower.contains(phrase))
}

fn limit_words(text: &str) -> String {
    text.trim().chars().take(LIMIT_WORDS_CHARS).collect()
}

pub fn limit_ended_by(value: &Value) -> Option<String> {
    match value["type"].as_str()? {
        "result" if value["is_error"] == true => value["result"]
            .as_str()
            .filter(|text| names_a_limit(text))
            .map(limit_words),
        "assistant" => {
            if let Some(error) = value["error"].as_str().filter(|error| {
                let lower = error.to_lowercase();
                lower.contains("rate_limit") || lower.contains("usage")
            }) {
                return Some(limit_words(error));
            }
            if value["isApiErrorMessage"] != true {
                return None;
            }
            let text: Vec<&str> = value["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str())
                .collect();
            let text = text.join(" ");
            names_a_limit(&text).then(|| limit_words(&text))
        }
        "rate_limit_event" => rate_limits_of(value)
            .refused()
            .map(|name| format!("the plan refused it for the {name}")),
        _ => None,
    }
}

fn is_server_error(status: u64) -> bool {
    (500..600).contains(&status)
}

fn names_an_outage(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let after_api_error = lower.strip_prefix("api error: ");
    let status = after_api_error
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|word| word.parse::<u64>().ok());
    let said = after_api_error.unwrap_or(&lower);
    status.is_some_and(is_server_error)
        || OUTAGE_OPENINGS
            .iter()
            .any(|opening| said.starts_with(opening))
}

pub fn outage_ended_by(value: &Value) -> Option<String> {
    if value["type"] != "result" || value["is_error"] != true || limit_ended_by(value).is_some() {
        return None;
    }
    let text = value["result"].as_str().unwrap_or_default();
    let status = value["api_error_status"]
        .as_u64()
        .filter(|status| is_server_error(*status));
    match status {
        Some(status) if text.trim().is_empty() => Some(format!("API error {status}")),
        Some(_) => Some(limit_words(text)),
        None => names_an_outage(text).then(|| limit_words(text)),
    }
}

pub fn sign_in_refused_by(result: &Value, last_error: Option<&str>) -> Option<String> {
    if result["type"] != "result"
        || result["is_error"] != true
        || last_error != Some(AUTHENTICATION_FAILED)
    {
        return None;
    }
    let text = result["result"].as_str().unwrap_or_default();
    Some(match text.trim() {
        "" => String::from(AUTHENTICATION_FAILED),
        said => limit_words(said),
    })
}

pub fn mcp_config(tools_command: &[String]) -> Value {
    let command = tools_command.first().cloned().unwrap_or_default();
    let args = tools_command.get(1..).unwrap_or_default();
    serde_json::json!({
        "mcpServers": {
            TOOLS_SERVER: {
                "type": "stdio",
                "command": command,
                "args": args,
                "alwaysLoad": true,
            }
        }
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct Tokens {
    input: Option<u64>,
    cached_input: Option<u64>,
    output: Option<u64>,
}

impl Tokens {
    fn reported(usage: &Value) -> Option<Self> {
        let tokens = Tokens {
            input: usage["input_tokens"]
                .as_u64()
                .zip(usage["cache_creation_input_tokens"].as_u64())
                .and_then(|(plain, written)| plain.checked_add(written)),
            cached_input: usage["cache_read_input_tokens"].as_u64(),
            output: usage["output_tokens"].as_u64(),
        };
        (tokens.input.is_some() || tokens.cached_input.is_some() || tokens.output.is_some())
            .then_some(tokens)
    }

    fn plus(self, other: Self) -> Self {
        let sum = |one: Option<u64>, two: Option<u64>| match (one, two) {
            (Some(one), Some(two)) => Some(one.saturating_add(two)),
            (one, two) => one.or(two),
        };
        Tokens {
            input: sum(self.input, other.input),
            cached_input: sum(self.cached_input, other.cached_input),
            output: sum(self.output, other.output),
        }
    }
}

fn tool_call(block: &Value) -> ToolCall {
    ToolCall::made(
        block["name"].as_str().unwrap_or_default().to_owned(),
        &block["input"],
    )
}

impl ToolCall {
    pub fn made(name: String, input: &Value) -> ToolCall {
        let input = match (name.as_str(), input["command"].as_str()) {
            (SHELL_TOOL, Some(command)) => command.to_owned(),
            _ => input.to_string(),
        };
        ToolCall {
            name,
            input,
            ..ToolCall::default()
        }
    }
}

fn tool_calls_on(line: &Value) -> impl Iterator<Item = ToolCall> {
    let blocks = line["message"]["content"].as_array().into_iter().flatten();
    blocks
        .filter(|block| block["type"] == "tool_use")
        .map(tool_call)
}

fn said_or_did(line_type: &str, block: &Value) -> Option<SaidOrDid> {
    let id = |field: &str| block[field].as_str().map(str::to_owned);
    match (line_type, block["type"].as_str()?) {
        ("assistant", "text") => unless_blank(block["text"].as_str()).map(SaidOrDid::Said),
        ("assistant", "thinking") => {
            unless_blank(block["thinking"].as_str()).map(SaidOrDid::Thought)
        }
        ("assistant", "tool_use") => Some(SaidOrDid::Called {
            id: id("id"),
            call: tool_call(block),
        }),
        ("user", "tool_result") => Some(SaidOrDid::Answered {
            id: id("tool_use_id"),
            failed: block["is_error"] == true,
            answer: text_of(&block["content"]),
        }),
        _ => None,
    }
}

fn entries_of(line: &Value) -> Vec<SessionEntry> {
    let line_type = line["type"].as_str().unwrap_or_default();
    let blocks = line["message"]["content"].as_array().into_iter().flatten();
    blocks
        .filter_map(|block| said_or_did(line_type, block))
        .map(|what| SessionEntry {
            by_subagent: line["parent_tool_use_id"].is_string(),
            what,
        })
        .collect()
}

#[derive(Default)]
struct CallsById(HashMap<String, usize>);

impl CallsById {
    fn made_on(&mut self, line: &Value, calls_before: usize) {
        let blocks = line["message"]["content"].as_array().into_iter().flatten();
        let calls = blocks.filter(|block| block["type"] == "tool_use");
        for (at, call) in (calls_before..).zip(calls) {
            if let Some(id) = call["id"].as_str() {
                self.0.insert(id.to_owned(), at);
            }
        }
    }

    fn answered_on<'a>(&self, line: &'a Value) -> impl Iterator<Item = (usize, &'a Value)> {
        let blocks = line["message"]["content"].as_array().into_iter().flatten();
        blocks
            .filter(|block| block["type"] == "tool_result")
            .filter_map(|block| Some((*self.0.get(block["tool_use_id"].as_str()?)?, block)))
    }
}

fn note_refusals(call: &mut ToolCall, answer: &Value) {
    let failed = answer["is_error"] == true;
    let text = text_of(&answer["content"]);
    call.refusals = CallRefused::told_by_claude_code(&call.name, failed, &text);
}

pub(crate) fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        content => {
            let blocks = content.as_array().into_iter().flatten();
            let texts: Vec<&str> = blocks.filter_map(|block| block["text"].as_str()).collect();
            texts.join("\n")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCall {
    pub id: Option<String>,
    pub call: ToolCall,
    pub at: Option<Timestamp>,
    pub cwd: Option<PathBuf>,
    pub limit: Option<SignedDuration>,
    pub answered: Option<KeptAnswer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptAnswer {
    pub at: Option<Timestamp>,
    pub told: AnswerTold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerTold {
    Passed,
    Failed,
    CutOff,
}

const BEGINS_THE_LINE_OF_A_CUT_OFF_COMMAND: [&str; 3] = [
    "Command timed out after ",
    "Command was moved to the background",
    "Command running in background with ID",
];

impl KeptAnswer {
    fn on(line: &Value, answer: &Value) -> KeptAnswer {
        let about = &line["toolUseResult"];
        let says_so = || {
            text_of(&answer["content"]).lines().any(|line| {
                BEGINS_THE_LINE_OF_A_CUT_OFF_COMMAND
                    .iter()
                    .any(|begins| line.starts_with(begins))
            })
        };
        let is_cut_off =
            about["interrupted"] == true || about["backgroundTaskId"].is_string() || says_so();
        KeptAnswer {
            at: timestamp_on(line),
            told: match answer["is_error"] == true {
                _ if is_cut_off => AnswerTold::CutOff,
                true => AnswerTold::Failed,
                false => AnswerTold::Passed,
            },
        }
    }
}

fn timestamp_on(line: &Value) -> Option<Timestamp> {
    line["timestamp"].as_str()?.parse().ok()
}

fn limit_asked_for(block: &Value) -> Option<SignedDuration> {
    let asked = block["input"]["timeout"].as_i64()?;
    Some(SignedDuration::from_millis(asked))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeptTranscript {
    pub calls: Vec<KeptCall>,
    pub by_subagent: bool,
}

pub fn parse_kept_transcript(text: &str) -> KeptTranscript {
    let mut kept = KeptTranscript::default();
    let mut by_the_session_itself = false;
    let mut calls_by_id = CallsById::default();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value["type"] == "user" {
            for (at, answer) in calls_by_id.answered_on(&value) {
                note_refusals(&mut kept.calls[at].call, answer);
                kept.calls[at].answered = Some(KeptAnswer::on(&value, answer));
            }
        }
        if value["type"] != "assistant" {
            continue;
        }
        let at = timestamp_on(&value);
        let cwd = value["cwd"].as_str().map(PathBuf::from);
        let calls_before = kept.calls.len();
        calls_by_id.made_on(&value, calls_before);
        let ids = value["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_use")
            .map(|block| {
                let id = block["id"].as_str().map(str::to_owned);
                (id, limit_asked_for(block))
            });
        kept.calls.extend(
            ids.zip(tool_calls_on(&value))
                .map(|((id, limit), call)| KeptCall {
                    id,
                    call,
                    at,
                    cwd: cwd.clone(),
                    limit,
                    answered: None,
                }),
        );
        if kept.calls.len() > calls_before && value["isSidechain"] != true {
            by_the_session_itself = true;
        }
    }
    kept.by_subagent = !kept.calls.is_empty() && !by_the_session_itself;
    kept
}

pub fn transcript_files(top: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let cannot_list = |error: std::io::Error| {
            std::io::Error::new(
                error.kind(),
                format!(
                    "cannot list the transcripts in {}: {error}",
                    folder.display()
                ),
            )
        };
        for entry in std::fs::read_dir(&folder).map_err(cannot_list)? {
            let entry = entry.map_err(cannot_list)?;
            let path = entry.path();
            let kind = entry.file_type().map_err(cannot_list)?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|found| found == TRANSCRIPT_EXTENSION)
            {
                found.push(path);
            }
        }
    }
    if found.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "no .{TRANSCRIPT_EXTENSION} transcript is under {}: name a folder under ~/.claude/projects",
                top.display()
            ),
        ));
    }
    found.sort();
    Ok(found)
}

pub fn parse_stream_json(text: &str) -> Transcript {
    let mut transcript = Transcript::default();
    let mut session_total = None;
    let mut last_error: Option<String> = None;
    let mut by_message = BTreeMap::new();
    let mut calls_by_id = CallsById::default();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if ((value["type"] == "system" && value["subtype"] == "init") || value["type"] == "result")
            && let Some(id) = value["session_id"].as_str()
        {
            transcript.native_id = Some(id.to_owned());
        }
        if value["type"] == "system"
            && value["subtype"] == "init"
            && let Some(model) = value["model"].as_str()
        {
            transcript.reported_model = Some(model.to_owned());
        }
        transcript.rate_limits.update(rate_limits_of(&value));
        if let Some(words) = limit_ended_by(&value) {
            transcript.limit_ended = Some(words);
        } else if value["type"] == "assistant" {
            transcript.limit_ended = None;
        }
        if matches!(value["type"].as_str(), Some("assistant" | "result")) {
            transcript.outage_ended = outage_ended_by(&value);
            transcript.sign_in_refused = sign_in_refused_by(&value, last_error.as_deref());
        }
        if value["type"] == "assistant" {
            last_error = value["error"].as_str().map(str::to_owned);
        }
        match value["type"].as_str() {
            Some("assistant") => {
                let message = &value["message"];
                if let Some(id) = message["id"].as_str()
                    && let Some(tokens) = Tokens::reported(&message["usage"])
                {
                    by_message.insert(id.to_owned(), tokens);
                }
                calls_by_id.made_on(&value, transcript.tools.len());
                transcript.tools.extend(tool_calls_on(&value));
            }
            Some("user") => {
                for (at, answer) in calls_by_id.answered_on(&value) {
                    if lost_tools::is_served(&transcript.tools[at].name) {
                        transcript.lost_tools = lost_tools::told_by_claude_code(
                            answer["is_error"] == true,
                            &text_of(&answer["content"]),
                        );
                    }
                    note_refusals(&mut transcript.tools[at], answer);
                }
            }
            Some("result") => {
                transcript.cost_micro_usd = value["total_cost_usd"]
                    .as_f64()
                    .filter(|cost| cost.is_finite() && *cost >= 0.0)
                    .map(|cost| (cost * 1_000_000.0).round() as u64);
                transcript.turns = value["num_turns"]
                    .as_u64()
                    .and_then(|turns| u32::try_from(turns).ok());
                transcript.duration_ms = value["duration_ms"].as_u64();
                session_total = Tokens::reported(&value["usage"]).or(session_total);
            }
            _ => {}
        }
    }
    let messages_total = by_message.into_values().reduce(Tokens::plus);
    transcript.tokens_are_partial = session_total.is_none() && messages_total.is_some();
    if let Some(tokens) = session_total.or(messages_total) {
        transcript.input_tokens = tokens.input;
        transcript.cached_input_tokens = tokens.cached_input;
        transcript.output_tokens = tokens.output;
    }
    transcript
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jiff::SignedDuration;

    use std::collections::BTreeSet;

    use super::{
        ClaudeCode, PermissionMode, follow_tool_calls, limit_ended_by, parse_kept_transcript,
        parse_stream_json, rate_limits_of,
    };
    use crate::check::RunCheck;
    use crate::session::{SessionEnv, SessionStart, ToolCall, Worker, WorkerChoice};

    fn allowed_check(name: &str, command: &[&str]) -> RunCheck {
        RunCheck {
            name: name.to_owned(),
            command: command.iter().map(|word| String::from(*word)).collect(),
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: crate::MustRunTests::OnATarget,
        }
    }

    const ECHO_HI: &str = r#"{"type":"system","subtype":"init","cwd":"/work","session_id":"00000000-0000-0000-0000-000000000000","tools":["Bash","Edit","Read"],"model":"claude-haiku-5-5","permissionMode":"default"}
{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_0","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_0","name":"Bash","input":{"command":"echo hi","description":"Print hi"},"caller":{"type":"direct"}}],"stop_reason":null,"usage":{"input_tokens":2,"output_tokens":20}},"parent_tool_use_id":null,"session_id":"00000000-0000-0000-0000-000000000000"}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_0","type":"tool_result","content":"hi","is_error":false}]},"parent_tool_use_id":null,"session_id":"00000000-0000-0000-0000-000000000000"}
{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_0","type":"message","role":"assistant","content":[{"type":"text","text":"The command `echo hi` ran and printed `hi`."}],"stop_reason":null,"usage":{"input_tokens":2,"output_tokens":1}},"parent_tool_use_id":null,"session_id":"00000000-0000-0000-0000-000000000000"}
{"type":"result","subtype":"success","is_error":false,"duration_ms":2528,"duration_api_ms":2739,"num_turns":2,"result":"The command `echo hi` ran and printed `hi`.","stop_reason":"end_turn","total_cost_usd":0.007552640000000001,"terminal_reason":"completed","session_id":"00000000-0000-0000-0000-000000000000"}
"#;

    #[test]
    fn a_real_session_reads_as_its_cost_turns_duration_and_tool_calls() {
        let transcript = parse_stream_json(ECHO_HI);
        assert_eq!(
            transcript.reported_model.as_deref(),
            Some("claude-haiku-5-5")
        );
        assert_eq!(transcript.cost_micro_usd, Some(7553));
        assert_eq!(transcript.turns, Some(2));
        assert_eq!(transcript.duration_ms, Some(2528));
        assert_eq!(
            transcript.tools,
            vec![ToolCall {
                name: String::from("Bash"),
                input: String::from("echo hi"),
                ..ToolCall::default()
            }]
        );
    }

    #[test]
    fn a_refusal_is_kept_with_the_call_it_answers_and_no_other() {
        let gh = crate::GH_REFUSED_IN_A_TRIAL;
        let call = |id: &str| serde_json::json!({"type": "tool_use", "id": id, "name": "Bash", "input": {"command": id}});
        let answer = |id: &str, content: serde_json::Value| {
            serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": true, "content": content}
            ]}})
        };
        let printed = [
            serde_json::json!({"type": "assistant", "message": {"content": [
                {"type": "text", "text": "both"}, call("a"), call("b")
            ]}}),
            serde_json::json!({"type": "assistant", "message": {"content": [call("c"), call("d")]}}),
            answer("c", format!("Exit code 1\n{gh}").into()),
            answer("b", serde_json::json!([{"type": "text", "text": gh}])),
            answer("a", "Exit code 1\nno such file".into()),
            answer("unknown", gh.into()),
        ]
        .map(|line| line.to_string())
        .join("\n");
        let refused = |calls: Vec<ToolCall>| -> Vec<String> {
            let refused = calls
                .into_iter()
                .filter(|call| call.refusals == BTreeSet::from([crate::CallRefused::GhInATrial]));
            refused.map(|call| call.input).collect()
        };
        assert_eq!(refused(parse_stream_json(&printed).tools), ["b", "c"]);
        let kept = parse_kept_transcript(&printed).calls;
        assert_eq!(
            refused(kept.into_iter().map(|kept| kept.call).collect()),
            ["b", "c"]
        );
    }

    #[test]
    fn input_written_to_the_cache_counts_as_input_and_input_read_from_it_as_cached() {
        let transcript = parse_stream_json(
            r#"{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":7,"cache_creation_input_tokens":7,"cache_read_input_tokens":7,"output_tokens":7}}}
{"type":"result","subtype":"success","usage":{"input_tokens":20,"cache_creation_input_tokens":30,"cache_read_input_tokens":100,"output_tokens":12}}"#,
        );
        assert_eq!(
            (
                transcript.input_tokens,
                transcript.cached_input_tokens,
                transcript.output_tokens
            ),
            (Some(50), Some(100), Some(12))
        );
        assert!(!transcript.tokens_are_partial);
    }

    const CUT_OFF: &str = r#"{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":100,"output_tokens":1}}}
{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":100,"output_tokens":5}}}
{"type":"assistant","message":{"id":"msg_0","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":100,"output_tokens":20}}}
{"type":"assistant","message":{"id":"msg_1","content":[],"usage":{"input_tokens":3,"cache_creation_input_tokens":10,"cache_read_input_tokens":130,"output_tokens":7}}}
{"type":"assistant","message":{"id":"msg_2","content":[],"usage":{"input_tokens":1,"cache_creation_input_tokens":4,"cache_read_input_tokens":140,"output_tokens":9}}}
{"type":"assistant","message":{"id":"msg_3","conte"#;

    #[test]
    fn a_stream_cut_off_counts_each_message_once_by_its_last_line_and_is_partial() {
        let without_usage = r#"{"type":"result","subtype":"error_during_execution"}"#;
        for text in [
            String::from(CUT_OFF),
            format!("{CUT_OFF}\n{without_usage}\n"),
        ] {
            let transcript = parse_stream_json(&text);
            assert_eq!(
                (
                    transcript.input_tokens,
                    transcript.cached_input_tokens,
                    transcript.output_tokens
                ),
                (Some(50), Some(370), Some(36)),
                "{text}"
            );
            assert!(transcript.tokens_are_partial, "{text}");
        }
    }

    #[test]
    fn a_result_line_with_usage_wins_over_what_the_messages_add_up_to() {
        let result = r#"{"type":"result","subtype":"success","usage":{"input_tokens":1,"cache_creation_input_tokens":2,"cache_read_input_tokens":40,"output_tokens":5}}"#;
        let transcript = parse_stream_json(&format!("{CUT_OFF}\n{result}\n"));
        assert_eq!(
            (
                transcript.input_tokens,
                transcript.cached_input_tokens,
                transcript.output_tokens
            ),
            (Some(3), Some(40), Some(5))
        );
        assert!(!transcript.tokens_are_partial);
    }

    #[test]
    fn a_session_with_no_usage_on_any_line_has_no_token_counts() {
        for text in [
            r#"{"type":"assistant","message":{"id":"msg_0","content":[]}}"#,
            r#"{"type":"result","subtype":"success","num_turns":2}"#,
        ] {
            let transcript = parse_stream_json(text);
            assert_eq!(
                (
                    transcript.input_tokens,
                    transcript.cached_input_tokens,
                    transcript.output_tokens
                ),
                (None, None, None),
                "{text}"
            );
            assert!(!transcript.tokens_are_partial, "{text}");
        }
    }

    #[test]
    fn a_tool_call_is_open_from_its_use_until_its_result() {
        let mut open = BTreeSet::new();
        let lines: Vec<&str> = ECHO_HI.lines().collect();
        follow_tool_calls(lines[0], &mut open);
        assert!(open.is_empty());
        follow_tool_calls(lines[1], &mut open);
        assert_eq!(open, BTreeSet::from([String::from("toolu_0")]));
        follow_tool_calls(lines[2], &mut open);
        assert!(open.is_empty(), "{open:?}");
        follow_tool_calls("not json", &mut open);
        assert!(open.is_empty());
    }

    #[test]
    fn another_tools_input_is_compact_json_cut_to_300_chars_and_junk_lines_are_skipped() {
        let long = "x".repeat(400);
        let text = format!(
            "not json\n{}\n",
            serde_json::json!({"type": "assistant", "message": {"content": [
                {"type": "text", "text": "hm"},
                {"type": "tool_use", "name": "Edit", "input": {"file_path": "a.rs", "new_string": long}}
            ]}})
        );
        let transcript = parse_stream_json(&text);
        assert_eq!(transcript.cost_micro_usd, None);
        assert_eq!(transcript.tools.len(), 1);
        assert_eq!(transcript.tools[0].name, "Edit");
        let shown = transcript.tools[0].input_shown();
        assert_eq!(shown.chars().count(), 300);
        assert!(shown.starts_with(r#"{"file_path":"a.rs","new_string":"xxx"#));
    }

    #[test]
    fn a_kept_transcript_gives_each_call_with_its_lines_time_and_directory() {
        let line = |sidechain: bool, cwd: &str| {
            serde_json::json!({
                "type": "assistant", "isSidechain": sidechain, "cwd": cwd,
                "timestamp": "2026-01-02T03:04:05.678Z",
                "message": {"content": [
                    {"type": "tool_use", "name": "Bash", "input": {"command": "ls"}}
                ]}
            })
            .to_string()
        };
        let kept = parse_kept_transcript(&format!(
            "{}\ncut off {{\n{}\n",
            line(false, "/w/a"),
            line(true, "/w/b")
        ));
        assert_eq!(
            kept.calls[0].at,
            Some("2026-01-02T03:04:05.678Z".parse().unwrap())
        );
        let directories: Vec<_> = kept.calls.iter().map(|call| call.cwd.clone()).collect();
        assert_eq!(
            directories,
            [Some(PathBuf::from("/w/a")), Some(PathBuf::from("/w/b"))]
        );
        assert!(
            !kept.by_subagent,
            "the session itself made one of the calls"
        );
        assert!(parse_kept_transcript(&line(true, "/w/b")).by_subagent);
        assert!(!parse_kept_transcript("").by_subagent);
    }

    #[test]
    fn a_bash_command_is_kept_to_2000_chars_so_an_inline_script_survives_whole() {
        let script = format!("python3 - <<'EOF'\n{}\nEOF", "print(1)\n".repeat(300));
        let text = format!(
            "{}\n",
            serde_json::json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": script}}
            ]}})
        );
        let transcript = parse_stream_json(&text);
        let shown = transcript.tools[0].input_shown();
        assert_eq!(shown.chars().count(), 2000);
        assert!(shown.starts_with("python3 - <<'EOF'\nprint(1)"));
    }

    #[test]
    fn the_command_line_allows_the_edit_tools_submit_and_each_may_run_exactly() {
        let worker = ClaudeCode {
            extra_args: vec![String::from("--max-turns"), String::from("40")],
            ..ClaudeCode::new("sonnet")
        };
        let env = SessionEnv {
            submit_command: vec![String::from("/usr/local/bin/wf"), String::from("submit")],
            may_run: vec![
                allowed_check("tests", &["cargo", "test"]),
                allowed_check("lint", &["just", "check"]),
            ],
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        assert_eq!(
            worker.command("Fix the bug.", &env).unwrap(),
            [
                "claude",
                "-p",
                "--model",
                "sonnet",
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "acceptEdits",
                "--session-id",
                "s1",
                "--max-turns",
                "40",
                "--allowedTools",
                "Read",
                "Edit",
                "Write",
                "Glob",
                "Grep",
                "Bash(/usr/local/bin/wf submit:*)",
                "Bash(cargo test)",
                "Bash(just check)",
                "--",
                "Fix the bug.",
            ]
        );
    }

    #[test]
    fn with_session_tools_the_launch_loads_only_the_factorys_server_and_allows_its_tools() {
        let env = SessionEnv {
            submit_command: vec![String::from("/bin/toy"), String::from("submit")],
            may_run: vec![allowed_check("tests", &["cargo", "test"])],
            workspace: PathBuf::from("/work"),
            tools_command: Some(vec![String::from("/bin/toy"), String::from("mcp")]),
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let worker = ClaudeCode::new("haiku");
        assert!(worker.speaks_mcp());
        let argv = worker.command("Fix it.", &env).unwrap();
        let config_at = argv.iter().position(|arg| arg == "--mcp-config").unwrap();
        assert_eq!(argv[config_at - 1], "--strict-mcp-config");
        let config: serde_json::Value = serde_json::from_str(&argv[config_at + 1]).unwrap();
        assert_eq!(
            config,
            serde_json::json!({"mcpServers": {"wf": {"type": "stdio", "command": "/bin/toy", "args": ["mcp"], "alwaysLoad": true}}})
        );
        let allowed_at = argv.iter().position(|arg| arg == "--allowedTools").unwrap();
        assert!(config_at < allowed_at);
        assert_eq!(
            argv[allowed_at + 1..],
            [
                "Read",
                "Edit",
                "Write",
                "Glob",
                "Grep",
                "mcp__wf",
                "Bash(/bin/toy submit:*)",
                "Bash(cargo test)",
                "--",
                "Fix it.",
            ]
        );
    }

    #[test]
    fn a_read_only_choice_gets_the_read_tools_and_the_factorys_server_and_nothing_that_writes() {
        let env = SessionEnv {
            submit_command: vec![String::from("/bin/toy"), String::from("submit")],
            may_run: vec![allowed_check("tests", &["cargo", "test"])],
            workspace: PathBuf::from("/work"),
            tools_command: Some(vec![String::from("/bin/toy"), String::from("mcp")]),
            choice: WorkerChoice::model("opus").read_only(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let worker = ClaudeCode::new("haiku")
            .permission_mode(PermissionMode::Auto)
            .settings("harness/auto-mode.json");
        let argv = worker.command("Review it.", &env).unwrap();
        let after = |flag: &str| {
            let at = argv.iter().position(|arg| arg == flag).unwrap();
            argv[at + 1].clone()
        };
        assert_eq!(after("--model"), "opus");
        assert_eq!(after("--permission-mode"), "dontAsk");
        assert_eq!(after("--tools"), "Read,Glob,Grep");
        assert!(!argv.iter().any(|arg| arg == "--settings"), "{argv:?}");
        assert!(
            argv.iter().any(|arg| arg == "--strict-mcp-config"),
            "{argv:?}"
        );
        let allowed_at = argv.iter().position(|arg| arg == "--allowedTools").unwrap();
        assert_eq!(
            argv[allowed_at + 1..],
            ["Read", "Glob", "Grep", "mcp__wf", "--", "Review it."]
        );
    }

    #[test]
    fn every_session_is_told_the_workers_effort_and_none_is_told_one_it_was_not_given() {
        let worker = ClaudeCode::new("haiku");
        let set = worker.clone().effort(crate::Effort::High);
        for choice in [WorkerChoice::default(), WorkerChoice::default().read_only()] {
            for session in [
                SessionStart::Fresh { id: "s1".into() },
                SessionStart::Continues { id: "s1".into() },
            ] {
                let env = SessionEnv {
                    submit_command: vec![String::from("wf"), String::from("submit")],
                    may_run: Vec::new(),
                    workspace: PathBuf::from("/work"),
                    tools_command: None,
                    choice: choice.clone(),
                    session,
                };
                let argv = set.command("Fix it.", &env).unwrap();
                assert!(
                    argv.windows(2).any(|pair| pair == ["--effort", "high"]),
                    "{argv:?}"
                );
                assert!(super::legacy_claude_command(&argv), "{argv:?}");
                let unset = worker.command("Fix it.", &env).unwrap();
                assert!(!unset.iter().any(|arg| arg == "--effort"), "{unset:?}");
            }
        }
    }

    #[test]
    fn a_continued_session_is_resumed_by_its_id() {
        let env = SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Continues {
                id: String::from("earlier"),
            },
        };
        let argv = ClaudeCode::new("haiku").command("Fix it.", &env).unwrap();
        let at = argv.iter().position(|arg| arg == "--resume").unwrap();
        assert_eq!(argv[at + 1], "earlier");
        assert!(!argv.iter().any(|arg| arg == "--session-id"), "{argv:?}");
    }

    #[test]
    fn every_session_has_the_harnesss_tools_in_its_prompt_from_the_first_turn() {
        for choice in [WorkerChoice::default(), WorkerChoice::default().read_only()] {
            for session in [
                SessionStart::Fresh { id: "s1".into() },
                SessionStart::Continues { id: "s1".into() },
            ] {
                let env = SessionEnv {
                    submit_command: vec![String::from("wf"), String::from("submit")],
                    may_run: Vec::new(),
                    workspace: PathBuf::from("/work"),
                    tools_command: Some(vec![String::from("wf"), String::from("mcp")]),
                    choice: choice.clone(),
                    session,
                };
                let argv = ClaudeCode::new("haiku").command("Fix it.", &env).unwrap();
                let config_at = argv.iter().position(|arg| arg == "--mcp-config").unwrap();
                let config: serde_json::Value = serde_json::from_str(&argv[config_at + 1]).unwrap();
                assert_eq!(
                    config["mcpServers"]["wf"]["alwaysLoad"], true,
                    "Mark the harness's server alwaysLoad in mcp_config, or the session looks its tools up before it can read its issue: {argv:?}"
                );
            }
        }
    }

    #[test]
    fn without_session_tools_no_mcp_server_is_loaded() {
        let env = SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let argv = ClaudeCode::new("haiku").command("Fix it.", &env).unwrap();
        assert!(!argv.iter().any(|arg| arg.contains("mcp")), "{argv:?}");
    }

    #[test]
    fn a_factory_can_run_sessions_in_auto_mode_with_its_own_settings_file() {
        let env = SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let worker = ClaudeCode::new("haiku")
            .permission_mode(PermissionMode::Auto)
            .settings("harness/auto-mode.json");
        let argv = worker.command("Fix it.", &env).unwrap();
        let mode_at = argv
            .iter()
            .position(|arg| arg == "--permission-mode")
            .unwrap();
        assert_eq!(argv[mode_at + 1], "auto");
        let settings_at = argv.iter().position(|arg| arg == "--settings").unwrap();
        assert_eq!(argv[settings_at + 1], "harness/auto-mode.json");
        assert!(settings_at < argv.iter().position(|arg| arg == "--").unwrap());
    }

    #[test]
    fn a_prompt_that_starts_with_a_dash_comes_after_the_end_of_the_flags() {
        let env = SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let argv = ClaudeCode::new("haiku")
            .command("--help is not a flag here", &env)
            .unwrap();
        assert_eq!(argv[argv.len() - 2..], ["--", "--help is not a flag here"]);
    }

    const WARNING: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1791670800,"rateLimitType":"five_hour","utilization":0.91,"overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"surpassedThreshold":0.9,"unifiedWindows":{"five_hour":{"utilization":0.925,"resetsAt":1791670800},"seven_day":{"utilization":0.65,"resetsAt":1791961200}},"overageEnabled":false},"uuid":"u","session_id":"s"}"#;
    const WEEK_ONLY: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796799600,"rateLimitType":"seven_day","overageStatus":"rejected","isUsingOverage":false,"unifiedWindows":{"seven_day":{"utilization":0.72,"resetsAt":1796799600,"status":"allowed"}}},"uuid":"u","session_id":"s"}"#;

    #[test]
    fn a_rate_limit_event_reads_as_each_windows_share_used_and_reset() {
        let value: serde_json::Value = serde_json::from_str(WARNING).unwrap();
        let limits = rate_limits_of(&value);
        let five = limits.five_hour.unwrap();
        assert_eq!(five.used_percent, 93);
        assert_eq!(five.resets_at.as_second(), 1_791_670_800);
        assert!(!five.refused);
        assert_eq!(limits.seven_day.unwrap().used_percent, 65);
        assert_eq!(limit_ended_by(&value), None);
    }

    #[test]
    fn a_transcript_keeps_each_windows_newest_reading_even_from_an_event_naming_one_window() {
        let transcript = parse_stream_json(&format!("{WARNING}\n{WEEK_ONLY}\n"));
        assert_eq!(transcript.rate_limits.five_hour.unwrap().used_percent, 93);
        assert_eq!(transcript.rate_limits.seven_day.unwrap().used_percent, 72);
        assert_eq!(transcript.limit_ended, None);
    }

    #[test]
    fn a_session_ended_by_the_limit_says_so_in_the_cli_s_own_lines_and_not_in_its_text() {
        let ended = parse_stream_json(
            r#"{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You've hit your limit · resets 3pm"}
"#,
        );
        assert_eq!(
            ended.limit_ended.as_deref(),
            Some("You've hit your limit · resets 3pm")
        );
        let retried_and_went_on = parse_stream_json(
            r#"{"type":"system","subtype":"api_retry","error_status":429}
{"type":"assistant","isApiErrorMessage":true,"message":{"content":[{"type":"text","text":"API Error: Rate limit reached"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"Carrying on."}]}}
{"type":"result","subtype":"error_during_execution","is_error":true,"result":"request req_4291 failed"}
"#,
        );
        assert_eq!(
            retried_and_went_on.limit_ended, None,
            "a limit the session got past, and a 429 inside an id, did not end it"
        );
        let refused = parse_stream_json(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791670800,"rateLimitType":"five_hour"}}
"#,
        );
        assert_eq!(
            refused.limit_ended.as_deref(),
            Some("the plan refused it for the 5-hour window")
        );
        let window = refused.rate_limits.five_hour.unwrap();
        assert!(window.refused);
        assert_eq!(window.used_percent, 100);
        let about_limits = parse_stream_json(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"The API's rate limit answers 429 here."}]}}
{"type":"result","subtype":"success","is_error":false,"result":"Handled the usage limit and 429s."}
"#,
        );
        assert_eq!(about_limits.limit_ended, None);
    }

    #[test]
    fn a_sign_in_is_refused_only_by_the_clis_own_error_field_and_its_failed_result() {
        let said = "Failed to authenticate. API Error: 403 Attention Required! | Cloudflare";
        let failed = serde_json::json!({
            "type": "assistant", "error": "authentication_failed",
            "message": {"content": [{"type": "text", "text": said}]},
        });
        let printed = serde_json::json!({
            "type": "user",
            "message": {"content": [{"type": "tool_result", "content": failed.to_string()}]},
        });
        let went_on = serde_json::json!({
            "type": "assistant", "message": {"content": [{"type": "text", "text": said}]},
        });
        let ended = |is_error: bool, text: &str| serde_json::json!({"type": "result", "is_error": is_error, "result": text});
        let refused = |lines: &[&serde_json::Value]| {
            let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
            parse_stream_json(&text.join("\n")).sign_in_refused
        };
        assert_eq!(
            refused(&[&failed, &ended(true, said)]).as_deref(),
            Some(said)
        );
        assert_eq!(
            refused(&[&failed, &ended(true, "")]).as_deref(),
            Some("authentication_failed")
        );
        for lines in [
            [&printed, &ended(true, said)].as_slice(),
            &[&failed, &went_on, &ended(true, said)],
            &[&failed, &ended(false, said)],
            &[&failed],
            &[&failed, &ended(true, said), &went_on],
        ] {
            assert_eq!(refused(lines), None, "{lines:?}");
        }
    }

    #[test]
    fn the_sign_in_and_its_end_are_read_from_what_the_cli_answers() {
        let read = |answer: &str| super::sign_in_answered(answer);
        let until = read(r#"{"loggedIn":true,"loginExpiresAt":"2030-01-02T03:04:05.678Z"}"#);
        assert_eq!(
            until.map(|sign_in| (sign_in.signed_in, sign_in.ends_at)),
            Some((true, Some("2030-01-02T03:04:05.678Z".parse().unwrap())))
        );
        let by_key = read(r#"{"loggedIn":true,"loginExpiresAt":null}"#).unwrap();
        assert_eq!((by_key.signed_in, by_key.ends_at), (true, None));
        assert!(!read(r#"{"loggedIn":false}"#).unwrap().signed_in);
        assert_eq!(read("Logged in"), None);
    }

    fn outage_in(result: &serde_json::Value) -> Option<String> {
        parse_stream_json(&result.to_string()).outage_ended
    }

    #[test]
    fn a_result_that_opens_with_a_provider_failure_or_carries_its_status_is_an_outage() {
        for text in [
            "API Error: 500 Internal server error. This is a server-side issue.",
            "API Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}",
            "API Error: Repeated 529 Overloaded errors. The API is at capacity.",
            "API Error: Overloaded",
            "API Error: Connection lost mid-response. The response above may be incomplete.",
            "API Error: Connection to the API was lost (ECONNRESET). This is usually temporary — try again.",
            "Unable to connect to API (ECONNREFUSED)",
            "Connection refused — a firewall or proxy may be blocking it (ConnectionRefused)",
            "Can't reach the API server — check your internet or DNS (ENOTFOUND)",
            "Request timed out. Check your internet connection and proxy settings",
        ] {
            let result = serde_json::json!({"type": "result", "is_error": true, "result": text});
            assert_eq!(outage_in(&result).as_deref(), Some(text));
        }
        let by_status = serde_json::json!({
            "type": "result", "is_error": true, "api_error_status": 503, "result": "",
        });
        assert_eq!(outage_in(&by_status).as_deref(), Some("API error 503"));
    }

    #[test]
    fn an_error_of_the_sessions_own_a_limit_and_a_session_that_went_on_are_no_outage() {
        for text in [
            "API Error: 400 the prompt says 529 Overloaded",
            "The build failed: connection refused",
            "connection refused",
            "API Error: 5290 is no status",
            "You've hit your limit · resets 3pm",
        ] {
            let result = serde_json::json!({"type": "result", "is_error": true, "result": text});
            assert_eq!(outage_in(&result), None, "{text}");
        }
        let fine = serde_json::json!({
            "type": "result", "is_error": false, "result": "Overloaded functions are gone.",
        });
        assert_eq!(outage_in(&fine), None);
        let went_on = parse_stream_json(
            r#"{"type":"result","is_error":true,"result":"API Error: Overloaded"}
{"type":"assistant","message":{"content":[{"type":"text","text":"Carrying on."}]}}
"#,
        );
        assert_eq!(went_on.outage_ended, None);
    }
}
