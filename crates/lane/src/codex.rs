use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::call_refused::CallRefused;
use crate::claude::{LIMIT_WORDS_CHARS, SHELL_TOOL, text_of};
use crate::codex_hooks::{
    BYPASSES_TRUST, Installed, NO_SESSION_STARTS_WITH, Unfit, only_the_factorys,
};
use crate::latest_call::{CallsMade, LatestCall, events_at_the_end};
use crate::lost_tools;
use crate::session_entries::{SaidOrDid, SessionEntry, unless_blank};
use crate::usage::{RateLimits, Window, WindowName, used_percent};
use crate::{
    Effort, PermissionMode, Plan, ProviderLink, SessionEnv, SessionStart, ToolCall, Transcript,
    Worker, WorkerChoice,
};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Codex {
    pub model: String,
    pub effort: Option<Effort>,
    pub sessions: Option<PathBuf>,
    pub pins_model: bool,
    pub runs_hooks: bool,
}

impl Codex {
    pub fn new(model: &str) -> Self {
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")));
        Self {
            model: model.into(),
            effort: None,
            sessions: home.map(|h| h.join("sessions")),
            pins_model: false,
            runs_hooks: false,
        }
    }

    pub fn effort(mut self, effort: Effort) -> Self {
        self.effort = Some(effort);
        self
    }

    pub fn pin_model(mut self) -> Self {
        self.pins_model = true;
        self
    }

    pub fn runs_the_factorys_hooks(mut self) -> Self {
        self.runs_hooks = true;
        self
    }

    pub fn history_of(&self, thread: &str) -> Option<PathBuf> {
        history(self.sessions.as_deref()?, thread, DAYS_BELOW_THE_SESSIONS)
    }

    fn model_for<'a>(&'a self, choice: &'a WorkerChoice) -> &'a str {
        choice.model.as_deref().unwrap_or(&self.model)
    }

    fn mode_for(&self, choice: &WorkerChoice) -> PermissionMode {
        choice
            .permission_mode
            .unwrap_or(PermissionMode::AcceptEdits)
    }

    fn gives_hooks_to(&self, choice: &WorkerChoice) -> bool {
        self.runs_hooks && self.mode_for(choice) != PermissionMode::ReadOnly
    }

    fn hooks_for(&self, env: &SessionEnv) -> Result<Option<String>, String> {
        let Some(factory) = env
            .submit_command
            .first()
            .filter(|_| self.gives_hooks_to(&env.choice))
        else {
            return Ok(None);
        };
        let codex = Installed {
            program: PROGRAM,
            dir: &env.workspace,
            env: &BTreeMap::new(),
        };
        match codex.keys_of_other_hooks() {
            Ok(others) => Ok(Some(only_the_factorys(factory, &others))),
            Err(Unfit::Missing) => Ok(Some(NO_SESSION_STARTS_WITH.to_owned())),
            Err(why) => Err(why.to_string()),
        }
    }
}

fn history(root: &Path, id: &str, depth: u8) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        if depth == 0 {
            if entry.file_name().to_string_lossy().ends_with(&suffix) {
                return Some(entry.path());
            }
        } else if entry.file_type().is_ok_and(|t| t.is_dir())
            && let Some(path) = history(&entry.path(), id, depth - 1)
        {
            return Some(path);
        }
    }
    None
}

fn window_of(value: &Value) -> Option<(WindowName, Window)> {
    let name = WindowName::lasting(value["window_minutes"].as_u64()?)?;
    let window = Window {
        used_percent: used_percent(value["used_percent"].as_f64()? / 100.0)?,
        resets_at: jiff::Timestamp::from_second(value["resets_at"].as_i64()?).ok()?,
        refused: false,
    };
    Some((name, window))
}

fn rate_limits_of(token_count: &Value) -> RateLimits {
    let mut limits = RateLimits::default();
    for place in ["primary", "secondary"] {
        if let Some((name, window)) = window_of(&token_count["rate_limits"][place]) {
            limits.set(name, window);
        }
    }
    limits
}

fn last_turns_rate_limits(history: &Path) -> RateLimits {
    let mut limits = RateLimits::default();
    let Ok(file) = std::fs::File::open(history) else {
        return limits;
    };
    for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
        let Ok(event) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if event["type"] != "event_msg" {
            continue;
        }
        let payload = &event["payload"];
        match payload["type"].as_str() {
            Some("task_started") => limits = RateLimits::default(),
            Some("token_count") => limits = rate_limits_of(payload),
            _ => {}
        }
    }
    limits
}

pub const CODEX_SERVER_ENV: [&str; 8] = [
    "WF_STATE_DIR",
    "WF_UNIT",
    "WF_ATTEMPT",
    "WF_EFFECT",
    os::ADMISSION_DIR_ENV,
    os::OTHER_FACTORIES_ENV,
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

const NO_WEB_SEARCH: &str = r#"web_search="disabled""#;

pub const CODEX_OUTAGE_OPENINGS: [&str; 15] = [
    "server overloaded",
    "selected model is at capacity",
    "we're currently experiencing high demand",
    "exceeded retry limit, last status: 429",
    "exceeded retry limit, last status: 5",
    "unexpected status 5",
    "connection failed: ",
    "error while reading the server response",
    "request timed out",
    "stream disconnected before completion: stream closed before response.completed",
    "stream disconnected before completion: websocket closed by server",
    "stream disconnected before completion: error sending request",
    "stream disconnected before completion: error decoding response body",
    "stream disconnected before completion: idle timeout",
    "stream disconnected before completion: transport error",
];

const RECONNECTING: &str = "Reconnecting...";

fn names_an_outage(message: &str) -> bool {
    let lower = message.trim().to_lowercase().replace('’', "'");
    CODEX_OUTAGE_OPENINGS
        .iter()
        .any(|opening| lower.starts_with(opening))
}

fn server(command: &[String], passed_env: &BTreeMap<String, String>) -> String {
    let personal = passed_env
        .keys()
        .filter(|name| name.starts_with("WF_PERSONAL_"));
    let env = Value::from(
        CODEX_SERVER_ENV
            .into_iter()
            .chain(personal.map(String::as_str))
            .collect::<Vec<_>>(),
    );
    let program = Value::from(command.first().cloned().unwrap_or_default());
    let args = Value::from(command.get(1..).unwrap_or_default().to_vec());
    format!(
        r#"mcp_servers={{wf={{command={program},args={args},required=true,default_tools_approval_mode="approve",env_vars={env}}}}}"#
    )
}

const PROGRAM: &str = "codex";
const DAYS_BELOW_THE_SESSIONS: u8 = 3;
const EXCLUDE_SLASH_TMP: &str = "sandbox_workspace_write.exclude_slash_tmp=true";

pub fn needs_own_tmpdir(request: &jobs::Request) -> bool {
    request.env.contains_key(crate::WF_PROMPT_FILE)
        && matches!(request.command.as_slice(), [program, action, ..] if program == PROGRAM && action == "exec")
}

pub fn prompt_for_worker(worker: &dyn Worker, choice: &WorkerChoice, prompt: String) -> String {
    if worker.provider() == PROGRAM
        && worker.asked_permission_mode(choice) == Some(PermissionMode::AcceptEdits)
    {
        format!(
            "{prompt}\n\nUse `mktemp` or `$TMPDIR` for temporary files. This session cannot write to `/tmp`."
        )
    } else {
        prompt
    }
}

impl Worker for Codex {
    fn accepts_legacy_step(&self, _command: Option<&[String]>, _finished: bool) -> bool {
        false
    }

    fn assigns_native_id(&self) -> bool {
        true
    }

    fn why_its_program_is_unfit(
        &self,
        dir: &Path,
        lanes_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        if !self.runs_hooks {
            return None;
        }
        let codex = Installed {
            program: PROGRAM,
            dir,
            env: lanes_env,
        };
        match codex.runs_only_the_factorys_hooks() {
            Ok(()) | Err(Unfit::Missing) => None,
            Err(why) => Some(why.to_string()),
        }
    }

    fn sets_without_showing(&self) -> Vec<&'static str> {
        if self.runs_hooks {
            vec!["the factory's hooks"]
        } else {
            Vec::new()
        }
    }

    fn provider(&self) -> &str {
        "codex"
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
        true
    }
    fn plan(&self) -> Option<Plan> {
        Some(Plan::Codex)
    }
    fn program(&self) -> Option<&str> {
        Some(PROGRAM)
    }
    fn speaks_mcp(&self) -> bool {
        true
    }
    fn follows_tool_calls(&self) -> bool {
        true
    }

    fn validate(&self, env: &SessionEnv) -> Result<(), String> {
        if env.choice.permission_mode == Some(PermissionMode::Auto) {
            return Err(
                "Codex supports AcceptEdits or ReadOnly, remove Auto from this step".into(),
            );
        }
        if env
            .tools_command
            .as_ref()
            .and_then(|c| c.first())
            .is_none_or(|s| s.is_empty())
        {
            return Err("Codex requires the factory MCP server, enable session_tools".into());
        }
        if self.gives_hooks_to(&env.choice)
            && let Some(why) = self.why_its_program_is_unfit(&env.workspace, &BTreeMap::new())
        {
            return Err(why);
        }
        Ok(())
    }

    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        self.command_with_env(prompt, env, &BTreeMap::new())
    }

    fn command_with_env(
        &self,
        prompt: &str,
        env: &SessionEnv,
        passed_env: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        let sandbox = if self.mode_for(&env.choice) == PermissionMode::ReadOnly {
            "read-only"
        } else {
            "workspace-write"
        };
        let hooks = self.hooks_for(env)?;
        let switch_hooks = if hooks.is_some() {
            "--enable"
        } else {
            "--disable"
        };
        let mut args = [
            PROGRAM,
            "exec",
            "--json",
            "--ignore-user-config",
            "--ignore-rules",
            "--disable",
            "apps",
            "--disable",
            "plugins",
            switch_hooks,
            "hooks",
            "--disable",
            "multi_agent",
            "--disable",
            "multi_agent_v2",
            "-c",
            r#"approval_policy="never""#,
            "-c",
            NO_WEB_SEARCH,
            "-c",
            EXCLUDE_SLASH_TMP,
            "--sandbox",
            sandbox,
            "--model",
            self.model_for(&env.choice),
            "--cd",
        ]
        .map(String::from)
        .to_vec();
        args.push(env.workspace.to_string_lossy().into_owned());
        args.push("-c".into());
        args.push(server(
            env.tools_command.as_deref().unwrap_or_default(),
            passed_env,
        ));
        if let Some(effort) = self.asked_effort(&env.choice) {
            args.push("-c".into());
            args.push(format!(r#"model_reasoning_effort="{}""#, effort.name()));
        }
        if let Some(hooks) = hooks {
            args.extend([BYPASSES_TRUST.into(), "-c".into(), hooks]);
        }
        if let SessionStart::Continues { id } = &env.session {
            args.extend(["resume".into(), id.clone()]);
        }
        args.extend(["--".into(), prompt.to_owned()]);
        Ok(args)
    }

    fn can_continue(&self, id: &str, workspace: &Path) -> Result<(), String> {
        let meta = self
            .sessions
            .as_ref()
            .and_then(|root| history(root, id, DAYS_BELOW_THE_SESSIONS))
            .and_then(|file| std::fs::File::open(file).ok())
            .and_then(|file| BufReader::new(file).lines().next()?.ok())
            .and_then(|line| serde_json::from_str::<Value>(&line).ok());
        if meta.is_some_and(|v| {
            v["type"] == "session_meta"
                && v["payload"]["id"] == id
                && v["payload"]["cwd"].as_str().map(Path::new) == Some(workspace)
        }) {
            Ok(())
        } else {
            Err("no Codex history for that thread in this work tree".into())
        }
    }

    fn read(&self, output: &Path) -> Transcript {
        let Ok(file) = std::fs::File::open(output) else {
            return Transcript::default();
        };
        let mut transcript = Transcript::default();
        let mut calls_by_id = HashMap::new();
        for bytes in BufReader::new(file).split(b'\n').map_while(Result::ok) {
            let Ok(event) = serde_json::from_slice::<Value>(&bytes) else {
                if transcript.native_id.is_none()
                    && String::from_utf8_lossy(&bytes)
                        .contains("required MCP servers failed to initialize")
                {
                    transcript.failure=Some("Codex could not start the required wf MCP server, check the factory command and job output".into());
                }
                continue;
            };
            match event["type"].as_str() {
                Some("thread.started") if transcript.native_id.is_none() => {
                    transcript.native_id = event["thread_id"]
                        .as_str()
                        .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                        .map(String::from)
                }
                Some("turn.failed") => {
                    let error = &event["error"];
                    let message = error["message"].as_str().unwrap_or_default();
                    transcript.failure = Some(format!(
                        "Codex turn failed: {}",
                        message.chars().take(LIMIT_WORDS_CHARS).collect::<String>()
                    ));
                    if matches!(
                        error["code"].as_str(),
                        Some("usage_limit_reached" | "insufficient_quota")
                    ) || message
                        .to_lowercase()
                        .contains("you've hit your usage limit")
                    {
                        transcript.limit_ended =
                            Some(message.chars().take(LIMIT_WORDS_CHARS).collect());
                    } else if names_an_outage(message) {
                        transcript.outage_ended =
                            Some(message.chars().take(LIMIT_WORDS_CHARS).collect());
                    }
                }
                Some("turn.started" | "turn.completed") => {
                    if event["type"] == "turn.completed" {
                        let usage = &event["usage"];
                        transcript.cached_input_tokens = usage["cached_input_tokens"].as_u64();
                        transcript.input_tokens = usage["input_tokens"]
                            .as_u64()
                            .zip(transcript.cached_input_tokens)
                            .and_then(|(all, cached)| all.checked_sub(cached));
                        transcript.output_tokens = usage["output_tokens"].as_u64();
                    }
                    transcript.limit_ended = None;
                    transcript.outage_ended = None;
                    transcript.failure = None;
                }
                Some("item.started" | "item.completed" | "item.failed") => {
                    let item = &event["item"];
                    if let Some(id) = item["id"].as_str()
                        && let Some(call) = tool(item)
                    {
                        let at = *calls_by_id.entry(id.to_owned()).or_insert_with(|| {
                            transcript.tools.push(call);
                            transcript.tools.len() - 1
                        });
                        if event["type"] != "item.started" {
                            if lost_tools::is_served(&transcript.tools[at].name) {
                                transcript.lost_tools = lost_tools::told_by_codex(
                                    item["status"] == "failed",
                                    &answer_of(item),
                                );
                            }
                            note_refusals(&mut transcript.tools[at], item);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(history) = transcript
            .native_id
            .as_deref()
            .zip(self.sessions.as_deref())
            .and_then(|(id, root)| history(root, id, DAYS_BELOW_THE_SESSIONS))
        {
            transcript.rate_limits = last_turns_rate_limits(&history);
        }
        transcript
    }

    fn entries_on(&self, line: &str) -> Result<Vec<SessionEntry>, String> {
        let entries = serde_json::from_str::<Value>(line)
            .map(|event| said_or_did(&event))
            .unwrap_or_default();
        Ok(entries
            .into_iter()
            .map(SessionEntry::of_the_session)
            .collect())
    }

    fn hear(&self, line: &str, open: &mut BTreeSet<String>) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let item = &event["item"];
        match event["type"].as_str() {
            Some("turn.completed" | "turn.failed" | "turn.aborted" | "error") => open.clear(),
            Some("item.started") if tool(item).is_some() => {
                if let Some(id) = item["id"].as_str() {
                    open.insert(id.to_owned());
                }
            }
            Some("item.completed" | "item.failed" | "item.interrupted") => {
                if let Some(id) = item["id"].as_str() {
                    open.remove(id);
                }
            }
            _ => {}
        }
    }

    fn latest_call(&self, output: &Path) -> Option<LatestCall> {
        let mut made = CallsMade::default();
        for event in events_at_the_end(output) {
            let item = &event["item"];
            let id = item["id"].as_str();
            match event["type"].as_str() {
                Some("turn.completed" | "turn.failed" | "turn.aborted" | "error") => {
                    made.all_ended();
                }
                Some("item.started") => {
                    if let Some(call) = tool(item) {
                        made.opened(id, call, None);
                    }
                }
                Some("item.completed" | "item.failed" | "item.interrupted") => {
                    if let Some(id) = id
                        && !made.ended(id)
                        && let Some(call) = tool(item)
                    {
                        made.opened(Some(id), call, None);
                        made.ended(id);
                    }
                }
                _ => {}
            }
        }
        made.latest()
    }

    fn provider_link(&self, line: &str) -> Option<ProviderLink> {
        let event = serde_json::from_str::<Value>(line).ok()?;
        let kind = event["type"].as_str()?;
        let message = event["message"].as_str().unwrap_or_default();
        Some(if kind == "error" && message.starts_with(RECONNECTING) {
            ProviderLink::Reconnecting(message.chars().take(LIMIT_WORDS_CHARS).collect())
        } else {
            ProviderLink::Working
        })
    }
}

fn tool(item: &Value) -> Option<ToolCall> {
    let (name, input) = match item["type"].as_str()? {
        "command_execution" => {
            return Some(ToolCall {
                name: SHELL_TOOL.into(),
                input: item["command"].as_str()?.to_owned(),
                ..ToolCall::default()
            });
        }
        "file_change" => ("Edit".into(), &item["changes"]),
        "web_search" => ("WebSearch".into(), &item["query"]),
        "mcp_tool_call" => (
            format!(
                "mcp__{}__{}",
                item["server"].as_str()?,
                item["tool"].as_str()?
            ),
            &item["arguments"],
        ),
        _ => return None,
    };
    Some(ToolCall {
        name,
        input: input.to_string(),
        ..ToolCall::default()
    })
}

fn said_or_did(event: &Value) -> Vec<SaidOrDid> {
    let item = &event["item"];
    let text = || unless_blank(item["text"].as_str());
    let id = || item["id"].as_str().map(str::to_owned);
    let called = || tool(item).map(|call| SaidOrDid::Called { id: id(), call });
    let has_ended = match event["type"].as_str() {
        Some("item.started") => false,
        Some("item.completed" | "item.failed") => true,
        _ => return Vec::new(),
    };
    match (item["type"].as_str(), has_ended) {
        (Some("agent_message"), true) => text().map(SaidOrDid::Said).into_iter().collect(),
        (Some("reasoning"), true) => text().map(SaidOrDid::Thought).into_iter().collect(),
        (Some("web_search"), false) => Vec::new(),
        (_, false) => called().into_iter().collect(),
        (_, true) => called()
            .into_iter()
            .flat_map(|call| {
                let answered = SaidOrDid::Answered {
                    id: id(),
                    failed: event["type"] == "item.failed"
                        || matches!(item["status"].as_str(), Some("failed" | "declined")),
                    answer: answer_of(item),
                };
                [call, answered]
            })
            .collect(),
    }
}

fn note_refusals(call: &mut ToolCall, item: &Value) {
    let failed = item["status"] == "failed";
    call.refusals = CallRefused::told_by_the_trial(&call.name, failed, &answer_of(item));
}

fn answer_of(item: &Value) -> String {
    match item["aggregated_output"].as_str() {
        Some(printed) => printed.to_owned(),
        None => item["error"]["message"]
            .as_str()
            .map_or_else(|| text_of(&item["result"]["content"]), str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_required_factory_server_is_approved_and_the_prompt_is_data() -> Result<(), String> {
        let worker = Codex::new("default");
        let mut env = SessionEnv {
            workspace: "/tree".into(),
            choice: WorkerChoice::model("override"),
            session: SessionStart::Fresh {
                id: "logical".into(),
            },
            submit_command: vec![],
            may_run: vec![],
            tools_command: None,
        };
        assert!(worker.validate(&env).is_err());
        env.tools_command = Some(vec!["/run/a factory".into(), "mcp".into()]);
        let args = worker.command("--trust", &env)?;
        assert_eq!(&args[args.len() - 2..], ["--", "--trust"]);
        assert!(args.iter().any(|a| a == "--ignore-user-config"));
        for mode in [PermissionMode::AcceptEdits, PermissionMode::ReadOnly] {
            env.choice.permission_mode = Some(mode);
            let args = worker.command("task", &env)?;
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["-c", "sandbox_workspace_write.exclude_slash_tmp=true"]),
                "exclude /tmp from both Codex sandboxes: {args:?}"
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["-c", r#"web_search="disabled""#]),
                "Codex searches the web unless told not to, which brings in text by anyone: {args:?}"
            );
        }
        let config = args
            .iter()
            .find(|a| a.starts_with("mcp_servers="))
            .map(String::as_str)
            .unwrap_or_default();
        assert!(!args.iter().any(|a| a.contains("model_reasoning_effort")));
        env.session = SessionStart::Continues {
            id: "earlier".into(),
        };
        let told = worker.clone().effort(Effort::Xhigh).command("task", &env)?;
        let effort_at = told
            .windows(2)
            .position(|pair| pair == ["-c", r#"model_reasoning_effort="xhigh""#]);
        let resume_at = told.iter().position(|a| a == "resume");
        assert!(effort_at.is_some() && effort_at < resume_at, "{told:?}");
        for word in [
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "WF_STATE_DIR",
            "required=true",
            "/run/a factory",
            "default_tools_approval_mode",
        ] {
            assert!(config.contains(word));
        }
        env.choice.permission_mode = Some(PermissionMode::Auto);
        assert!(worker.validate(&env).is_err());
        Ok(())
    }

    #[test]
    fn a_reviewer_and_a_worker_without_the_setting_are_started_with_hooks_off() -> Result<(), String>
    {
        let mut env = SessionEnv {
            workspace: "/tree".into(),
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh { id: "s".into() },
            submit_command: vec!["/run/factory".into(), "submit".into()],
            may_run: vec![],
            tools_command: Some(vec!["/run/factory".into(), "mcp".into()]),
        };
        let without = Codex::new("test");
        let with = without.clone().runs_the_factorys_hooks();
        let has_hooks_off = |args: &[String]| {
            args.windows(2).any(|pair| pair == ["--disable", "hooks"])
                && !args
                    .iter()
                    .any(|arg| arg == BYPASSES_TRUST || arg.starts_with("hooks="))
        };
        let plain = without.command("task", &env)?;
        assert!(has_hooks_off(&plain), "{plain:?}");
        env.choice = env.choice.read_only();
        let review = with.command("task", &env)?;
        assert!(has_hooks_off(&review), "{review:?}");
        assert_eq!(review, without.command("task", &env)?);
        with.validate(&env)
    }

    #[test]
    fn a_codex_gone_when_asked_for_its_hooks_gets_a_setting_it_refuses_should_it_be_back()
    -> Result<(), String> {
        let env = SessionEnv {
            workspace: "/no/such/tree".into(),
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh { id: "s".into() },
            submit_command: vec!["/run/factory".into(), "submit".into()],
            may_run: vec![],
            tools_command: Some(vec!["/run/factory".into(), "mcp".into()]),
        };
        let args = Codex::new("test")
            .runs_the_factorys_hooks()
            .command("task", &env)?;
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-c", NO_SESSION_STARTS_WITH]),
            "a session must not start without the factory's hooks: {args:?}"
        );
        Ok(())
    }

    #[test]
    fn the_tool_server_is_handed_the_unit_it_serves_and_the_way_to_systemd() {
        let config = server(&["/run/factory".into(), "mcp".into()], &BTreeMap::new());
        let named = config
            .split_once("env_vars=[")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(names, _)| names)
            .unwrap_or_default();
        for (variable, without_it) in [
            ("WF_STATE_DIR", "it cannot find the factory's state"),
            ("WF_UNIT", "it does not know which unit it serves"),
            ("WF_ATTEMPT", "it does not know which attempt it serves"),
            ("WF_EFFECT", "it does not know which step it serves"),
            (
                "WF_ADMISSION_DIR",
                "a test's checks and jobs are admitted with the machine's real ones",
            ),
            (
                "WF_OTHER_FACTORIES",
                "a trial's session is told the names of the real factory's jobs",
            ),
            (
                "XDG_RUNTIME_DIR",
                "run_check and start_job cannot reach the systemd user manager",
            ),
            (
                "DBUS_SESSION_BUS_ADDRESS",
                "run_check and start_job cannot reach the systemd user manager",
            ),
        ] {
            assert!(
                named.split(',').any(|name| name == format!("{variable:?}")),
                "Codex starts the tool server with only the variables SERVER_ENV names, and without {variable} {without_it}: {config}"
            );
        }
    }

    #[test]
    fn only_a_failed_turn_that_opens_with_a_provider_failure_is_an_outage() -> std::io::Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let printed = r#"{"type":"item.completed","item":{"id":"1","type":"command_execution","command":"curl","aggregated_output":"connection failed: connection refused"}}"#;
        for (message, outage) in [
            (
                "Selected model is at capacity. Please try a different model.",
                true,
            ),
            (
                "We’re currently experiencing high demand, which may cause temporary errors.",
                true,
            ),
            (
                "unexpected status 503 Service Unavailable: upstream connect error",
                true,
            ),
            (
                "stream disconnected before completion: error sending request for url",
                true,
            ),
            (
                "unexpected status 400 Bad Request: the input says connection failed: 503",
                false,
            ),
            (
                "stream disconnected before completion: Incomplete response returned, reason: content_filter",
                false,
            ),
            ("the command failed: connection refused", false),
        ] {
            let failed = serde_json::json!({"type": "turn.failed", "error": {"message": message}});
            std::fs::write(file.path(), format!("{printed}\n{failed}\n"))?;
            let transcript = Codex::new("test").read(file.path());
            assert_eq!(
                transcript.outage_ended.as_deref(),
                outage.then_some(message),
                "{message}"
            );
            assert_eq!(transcript.limit_ended, None);
        }
        Ok(())
    }

    #[test]
    fn only_codexs_own_error_event_says_it_is_reconnecting() {
        let words =
            "Reconnecting... waiting for network (Connection failed: error sending request)";
        let reconnecting = Some(ProviderLink::Reconnecting(words.into()));
        for (line, link) in [
            (
                serde_json::json!({"type": "error", "message": words}).to_string(),
                reconnecting,
            ),
            (
                serde_json::json!({"type": "error", "message": format!("the build said {words}")})
                    .to_string(),
                Some(ProviderLink::Working),
            ),
            (
                serde_json::json!({"type": "item.completed", "item": {
                    "id": "1", "type": "command_execution", "command": "ping", "aggregated_output": words,
                }})
                .to_string(),
                Some(ProviderLink::Working),
            ),
            (
                serde_json::json!({"type": "item.completed", "item": {
                    "id": "2", "type": "agent_message", "text": words,
                }})
                .to_string(),
                Some(ProviderLink::Working),
            ),
            (words.to_owned(), None),
        ] {
            assert_eq!(Codex::new("test").provider_link(&line), link, "{line}");
        }
    }

    fn limits_after(history: &str) -> std::io::Result<RateLimits> {
        let id = "00000000-0000-7000-8000-000000000001";
        let home = tempfile::tempdir()?;
        let day = home.path().join("2026/01/01");
        std::fs::create_dir_all(&day)?;
        std::fs::write(day.join(format!("rollout-{id}.jsonl")), history)?;
        let output = home.path().join("output");
        let started = serde_json::json!({"type": "thread.started", "thread_id": id});
        std::fs::write(&output, started.to_string())?;
        let worker = Codex {
            sessions: Some(home.path().to_owned()),
            ..Codex::new("test")
        };
        Ok(worker.read(&output).rate_limits)
    }

    fn token_count(rate_limits: Value) -> String {
        serde_json::json!({
            "type": "event_msg",
            "payload": {"type": "token_count", "info": null, "rate_limits": rate_limits},
        })
        .to_string()
    }

    const TURN_STARTED: &str = r#"{"type":"event_msg","payload":{"type":"task_started"}}"#;

    #[test]
    fn a_window_is_named_by_its_length_wherever_the_history_puts_it() -> std::io::Result<()> {
        let lasting = |minutes: u64, used: f64| serde_json::json!({"used_percent": used, "window_minutes": minutes, "resets_at": 1_800_000_000});
        let used = |primary: Value, secondary: Value| {
            let event =
                token_count(serde_json::json!({"primary": primary, "secondary": secondary}));
            limits_after(&event).map(|limits| {
                [limits.five_hour, limits.seven_day].map(|window| window.map(|w| w.used_percent))
            })
        };
        assert_eq!(used(lasting(10_080, 7.0), Value::Null)?, [None, Some(7)]);
        assert_eq!(
            used(lasting(10_080, 7.0), lasting(300, 92.5))?,
            [Some(93), Some(7)]
        );
        assert_eq!(
            used(lasting(300, 92.5), lasting(10_080, 7.0))?,
            [Some(93), Some(7)]
        );
        assert_eq!(used(lasting(60, 50.0), Value::Null)?, [None, None]);
        Ok(())
    }

    #[test]
    fn the_last_reading_of_the_last_turn_counts_and_a_history_without_one_is_none()
    -> std::io::Result<()> {
        let week = |used: u32| {
            token_count(serde_json::json!({
                "primary": {"used_percent": used, "window_minutes": 10_080, "resets_at": 1_800_000_000},
                "secondary": null,
            }))
        };
        let (older, newer) = (week(40), week(41));
        let absent = token_count(Value::Null);
        for (history, used, why) in [
            (
                format!("{TURN_STARTED}\n{older}\n{newer}\nnot json\n{{\"type\":"),
                Some(41),
                "unreadable lines are passed over",
            ),
            (
                format!("{TURN_STARTED}\n{older}\n{TURN_STARTED}\n"),
                None,
                "a resumed session refused at once has no reading of its own, and the earlier turn's is old",
            ),
            (absent, None, "an event without limits is no reading"),
            (String::new(), None, "an empty history is no reading"),
        ] {
            assert_eq!(
                limits_after(&history)?.seven_day.map(|w| w.used_percent),
                used,
                "{why}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_refusal_is_read_from_the_item_once_it_ended() -> std::io::Result<()> {
        let gh = crate::GH_REFUSED_IN_A_TRIAL;
        let told = format!(
            "{} issue view 7 in /w failed with exit code 1: ",
            crate::RUNS_FOR_GH_IN_A_TRIAL
        );
        let item =
            |event: &str, item: Value| serde_json::json!({"type": event, "item": item}).to_string();
        let read = |id: &str, more: Value| {
            let mut read = serde_json::json!({"id": id, "type": "mcp_tool_call", "server": "wf", "tool": "github_read", "arguments": {}});
            if let (Some(read), Value::Object(more)) = (read.as_object_mut(), more) {
                read.extend(more);
            }
            read
        };
        let shell = |printed: &str| serde_json::json!({"id": "1", "type": "command_execution", "command": "gh", "aggregated_output": printed});
        let content = serde_json::json!({"content": [{"type": "text", "text": told}]});
        let printed = [
            item("item.started", shell("")),
            item("item.completed", shell(&format!("{gh}\n"))),
            item(
                "item.completed",
                read(
                    "2",
                    serde_json::json!({"status": "failed", "result": content}),
                ),
            ),
            item(
                "item.failed",
                read(
                    "3",
                    serde_json::json!({"status": "failed", "error": {"message": told}}),
                ),
            ),
            item(
                "item.completed",
                read(
                    "4",
                    serde_json::json!({"status": "completed", "result": content}),
                ),
            ),
            item("item.started", read("5", Value::Null)),
        ];
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), printed.join("\n"))?;
        let refused: Vec<bool> = Codex::new("test")
            .read(file.path())
            .tools
            .iter()
            .map(|call| call.refusals.contains(&CallRefused::GhInATrial))
            .collect();
        assert_eq!(refused, [true, true, true, false, false]);
        Ok(())
    }

    #[test]
    fn codex_events_count_tools_once_and_only_terminal_plan_errors_pause() -> std::io::Result<()> {
        let worker = Codex::new("test");
        let file = tempfile::NamedTempFile::new()?;
        let events = r#"{"type":"thread.started","thread_id":"00000000-0000-7000-8000-000000000001"}
{"type":"item.started","item":{"id":"1","type":"command_execution","command":"ls"}}
{"type":"item.started","item":{"id":"2","type":"mcp_tool_call","server":"wf","tool":"run_check","arguments":{}}}
{"type":"item.completed","item":{"id":"1","type":"command_execution","command":"ls","aggregated_output":"rate limit"}}
{"type":"item.completed","item":{"id":"2","type":"mcp_tool_call","server":"wf","tool":"run_check","status":"failed"}}
{"type":"item.completed","item":{"id":"3","type":"web_search","query":"test"}}
{"type":"turn.completed","usage":{"input_tokens":150,"cached_input_tokens":100,"output_tokens":12}}
{"type":"turn.failed","error":{"message":"transport failure"}}
{"type":"partial"#;
        std::fs::write(file.path(), events)?;
        let result = worker.read(file.path());
        assert_eq!(
            result
                .tools
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["Bash", "mcp__wf__run_check", "WebSearch"]
        );
        assert_eq!(
            (
                result.input_tokens,
                result.cached_input_tokens,
                result.output_tokens
            ),
            (Some(50), Some(100), Some(12)),
            "Codex counts cached input inside input_tokens, so it is taken out"
        );
        assert_eq!(
            result.reported_model, None,
            "Codex reports no model, and the asked one in its place would hide a moved alias"
        );
        assert!(result.limit_ended.is_none() && result.cost_micro_usd.is_none());
        let mut open = BTreeSet::new();
        for (line, count) in events.lines().zip([0, 1, 2, 1, 0]) {
            worker.hear(line, &mut open);
            assert_eq!(open.len(), count);
        }
        std::fs::write(
            file.path(),
            r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#,
        )?;
        assert!(worker.read(file.path()).limit_ended.is_some());
        Ok(())
    }
}
