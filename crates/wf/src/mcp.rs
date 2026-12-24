use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;
use lane::{
    ASK_OWNER_TOOL, CheckRunner, Clock, DEFAULT_CHECK_WAIT, FilesCopies, Finding, FindingKind,
    GITHUB_READ_TOOL, GithubRead, HAND_OVER_TOOL, JOB_TOOL, MAX_CHECK_WAIT, NEEDED_CHECKS_TOOL,
    NEW_TESTS_TOOL, OwnerChecks, OwnerQuestion, OwnerScope, PAST_ANSWERS_TOOL, Prepare,
    READ_INPUTS_TOOL, RUN_CHECK_TOOL, RunAsk, START_JOB_TOOL, SUBMIT_TOOL, SessionScope, Submitted,
    Submitter, TAKE_TOOL, TOOL_SERVER_ENDS, TOOLS_SERVER, Unanswered, VERIFIED_TOOL,
};
use os::Os;
use serde::Deserialize;
use serde_json::{Value, json};
use store::Store;
use tracker::{Question, QuestionOption, Resolution, ServerWas, Tracker, Unit, UnitId};

use crate::new_tests::Proving;
use crate::opened::Opened;
use crate::output::Render;
use crate::owner_take::{Taking, owners_submit_tool, take_tool};
use crate::tool_answer::Answer;

pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const GITHUB_READ_RULE: &str = "Read GitHub issues, pull requests and failed job logs with `github_read`. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.";
const HAND_OVER_RULE: &str = "Never merge a pull request yourself, with `gh pr merge`, a push or on GitHub: call hand_over with its number once it is ready. The stack lander checks it with the others and lands it, so it needs no full check first, while a merge by hand throws away the check the stack lander is running.";
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const MAX_TOOL_NAME: usize = 64 - "mcp____".len() - TOOLS_SERVER.len();

#[derive(Debug, Clone, Copy)]
pub enum ToolFn {
    OnUnit(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    OnWork(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    Anywhere(fn(&Checkout<'_>, &Value) -> Result<String, String>),
}

impl ToolFn {
    pub fn needs_a_unit(self) -> bool {
        matches!(self, ToolFn::OnUnit(_) | ToolFn::OnWork(_))
    }

    fn is_offered_to(self, session: &Served) -> bool {
        match session {
            Served::Lane(scope) => {
                scope.submitter == Submitter::Session || !matches!(self, ToolFn::OnWork(_))
            }
            Served::Owner(owner) => owner.taking.is_some() || !self.needs_a_unit(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SessionTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub call: ToolFn,
}

#[derive(Debug, Clone)]
pub struct JobTarget {
    pub job: String,
    pub description: String,
    pub args: fn(&Path, &str) -> Result<Vec<String>, String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Checkout<'a> {
    pub root: &'a Path,
    pub gh: &'a lane::Gh,
    pub state_dir: &'a Path,
}

pub enum Served {
    Lane(Box<SessionScope>),
    Owner(Box<OwnerSession>),
}

pub struct OwnerSession {
    pub scope: OwnerScope,
    pub instructions: String,
    pub taking: Option<Taking>,
    pub started: Vec<StartedHere>,
    pub checks: OwnerChecks,
    pub repo: lane::Repo,
    pub session_lock: Option<Result<lane::NameGuard, String>>,
    pub opened: Option<Opened>,
    pub hands_over_to: Option<lane::Repo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedHere {
    pub run: String,
    pub job: jobs::JobId,
    pub unit: os::JobName,
}

impl StartedHere {
    fn may_still_run(&self, os: &dyn Os) -> bool {
        !matches!(
            os.observe(&self.unit),
            os::Observed::Absent | os::Observed::Ended(_)
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ToolScope<'a> {
    pub unit: &'a Unit,
    pub attempt: u32,
    pub submitter: Submitter,
    pub session: &'a str,
    pub workspace: &'a Path,
    pub answers: &'a [tracker::Answer],
}

pub fn check_tools(tools: &[SessionTool]) -> Result<(), String> {
    for (n, tool) in tools.iter().enumerate() {
        let plain = !tool.name.is_empty()
            && tool.name.len() <= MAX_TOOL_NAME
            && tool
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            return Err(format!(
                "the factory tool {:?} needs a name of 1 to {MAX_TOOL_NAME} ASCII letters, digits and underscores",
                tool.name
            ));
        }
        if lane::HARNESS_TOOLS.contains(&tool.name.as_str()) {
            return Err(format!(
                "the factory tool {:?} has the name of a harness tool: rename it",
                tool.name
            ));
        }
        if tools[..n].iter().any(|earlier| earlier.name == tool.name) {
            return Err(format!(
                "two factory tools are named {:?}: rename one",
                tool.name
            ));
        }
        if tool.description.trim().is_empty() {
            return Err(format!(
                "the factory tool {:?} has no description: say in it when to use the tool, which is all a session has to find it by",
                tool.name
            ));
        }
    }
    Ok(())
}

pub struct Server<'a> {
    pub gh: lane::Gh,
    pub factory: &'a str,
    pub session: Served,
    pub state_dir: PathBuf,
    pub store: Store,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub tools: &'a [SessionTool],
    pub job_targets: &'a [JobTarget],
    pub passed_env: BTreeMap<String, String>,
    pub memory_reserve: u64,
    pub machine_file: Option<PathBuf>,
    pub stop_timeout: Duration,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub max_attempts: u32,
    pub unanswered: Unanswered,
    pub prepare: Option<Prepare>,
    pub instructions_unheard: bool,
    pub copies: FilesCopies,
    pub proving: Proving,
}

struct RpcError {
    code: i64,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubReadArgs {
    kind: GithubRead,
    number: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandOverArgs {
    number: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitArgs {
    outcome: String,
    #[serde(default)]
    report: Option<String>,
    #[serde(default)]
    job: Option<i64>,
    #[serde(default)]
    findings: Vec<Finding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartJobArgs {
    name: String,
    #[serde(default)]
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobArgs {
    id: i64,
    #[serde(default)]
    wait_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCheckArgs {
    check: String,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    restart: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskOwnerArgs {
    question: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    options: Vec<QuestionOption>,
    #[serde(default)]
    default: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PastAnswersArgs {
    #[serde(alias = "query")]
    words: String,
}

pub const PAST_ANSWERS_SHOWN: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    InputClosed,
    StoreMoved(CallAfterTheMove),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallAfterTheMove {
    pub moved: store::Moved,
    pub line: String,
    pub refusal: Value,
}

impl CallAfterTheMove {
    pub fn unanswered_before(&self, read_ahead: Vec<u8>) -> Vec<u8> {
        let mut unanswered = self.line.clone().into_bytes();
        unanswered.push(b'\n');
        unanswered.extend(read_ahead);
        unanswered
    }
}

pub fn send(output: &mut impl Write, message: &Value) -> std::io::Result<()> {
    writeln!(output, "{message}")?;
    output.flush()
}

pub fn tools_changed() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
}

pub fn store_moved_answer(
    moved: store::Moved,
    left_running: &[&StartedHere],
    reached_by_the_next: bool,
) -> String {
    let mut answer = format!(
        "Nothing was done: this factory moved to a newer wf build while this server ran ({moved}). This server ends now. Make the same call again; the newer wf build answers it."
    );
    if !left_running.is_empty() {
        let jobs: Vec<String> = left_running
            .iter()
            .map(|started| format!("{} (job {})", started.run, started.job))
            .collect();
        let reached = if reached_by_the_next {
            "The server answering next for this session reaches them: it reports on them, stops them, and ends them with the session. If none comes, each ends at its time limit."
        } else {
            "The server answering next cannot reach them, since this one does not hold the session's lock (a claude -p inside a thread, or a session with no id), so it cannot report on or stop them, and each ends at its time limit."
        };
        answer.push_str(&format!(
            " The jobs this session started keep running: {}. {reached}",
            jobs.join(", ")
        ));
    }
    answer
}

pub fn lanes_store_moved_answer(moved: store::Moved) -> String {
    format!(
        "Nothing was done: this factory moved to a newer wf build while this server ran ({moved}), and no copy of that build could answer in its place. {TOOL_SERVER_ENDS}. Leave your work as it is and end your turn without submitting: the lane then goes on with this session once more, with its tools back."
    )
}

pub fn unheard(instructions: &str) -> String {
    format!(
        "This session began before its harness was built, so it has not heard what the harness tells a session at its start:\n{instructions}"
    )
}

pub fn take_held_request(file: &Path) -> anyhow::Result<String> {
    let held = std::fs::read_to_string(file).with_context(|| {
        format!(
            "cannot read {}, the request the launcher held for this server: start the session again",
            file.display()
        )
    })?;
    std::fs::remove_file(file).with_context(|| format!("cannot remove {}", file.display()))?;
    Ok(held.trim_end_matches('\n').to_owned())
}

fn is_tool_call(message: &Value) -> bool {
    message.get("method").and_then(Value::as_str) == Some("tools/call")
        && message.get("id").is_some()
}

impl Server<'_> {
    pub fn serves(&self) -> String {
        match &self.session {
            Served::Lane(scope) => format!(
                "the {} of unit {} at attempt {}",
                scope.submitter.kind(),
                scope.unit.id,
                scope.attempt
            ),
            Served::Owner(owner) => format!("the owner's session {}", owner.scope.server),
        }
    }

    pub fn serve(
        &mut self,
        input: impl Iterator<Item = std::io::Result<String>>,
        mut output: impl Write,
    ) -> anyhow::Result<Ended> {
        for line in input {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(message) if is_tool_call(&message) => match self.store.moved() {
                    Ok(Some(moved)) => {
                        let id = message.get("id").cloned().unwrap_or(Value::Null);
                        let refusal = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": self.store_moved_answer(moved) }],
                                "isError": true,
                            },
                        });
                        return Ok(Ended::StoreMoved(CallAfterTheMove {
                            moved,
                            line,
                            refusal,
                        }));
                    }
                    Ok(None) | Err(_) => self
                        .handle(&message)
                        .map(|reply| self.or_moved_meanwhile(reply)),
                },
                Ok(message) => self.handle(&message),
                Err(error) => Some(error_reply(
                    Value::Null,
                    RpcError {
                        code: PARSE_ERROR,
                        message: format!("not JSON: {error}"),
                    },
                )),
            };
            if let Some(reply) = reply {
                send(&mut output, &reply)?;
            }
        }
        Ok(Ended::InputClosed)
    }

    fn or_moved_meanwhile(&self, mut reply: Value) -> Value {
        let refused = reply.pointer("/result/isError") == Some(&Value::Bool(true));
        if refused
            && let Ok(Some(moved)) = self.store.moved()
            && let Some(text) = reply.pointer_mut("/result/content/0/text")
        {
            let said = text.as_str().unwrap_or_default();
            *text = Value::from(format!(
                "This factory moved to a newer wf build while this call ran ({moved}), so the call may be partly done. Make the same call again; the newer wf build answers it. This call ended with: {said}"
            ));
        }
        reply
    }

    fn store_moved_answer(&self, moved: store::Moved) -> String {
        let (left_running, reached_by_the_next): (Vec<&StartedHere>, bool) = match &self.session {
            Served::Owner(owner) => (
                owner
                    .started
                    .iter()
                    .filter(|started| started.may_still_run(self.os))
                    .collect(),
                owner.scope.holder.is_some(),
            ),
            Served::Lane(_) => return lanes_store_moved_answer(moved),
        };
        store_moved_answer(moved, &left_running, reached_by_the_next)
    }

    pub fn remove_copies_left(&mut self) {
        if let Served::Owner(owner) = &self.session {
            self.copies = FilesCopies::new();
            let scope = owner.scope.clone();
            if let Err(error) = scope.remove_copies_left(&mut self.runner()) {
                tracing::warn!(name: "mcp.copies_not_removed", error = %error, "mcp.copies_not_removed");
            }
        }
    }

    pub fn stop_jobs_left_by_owner_sessions(&mut self) {
        if let Served::Owner(_) = &self.session
            && let Err(error) = OwnerScope::stop_overrun(&mut self.runner())
        {
            tracing::warn!(
                name: "mcp.left_jobs_not_stopped",
                error = %error,
                "mcp.left_jobs_not_stopped"
            );
        }
    }

    pub fn opened_session_was(&mut self, was: ServerWas) -> Option<tracker::OpenedSessionId> {
        let now = self.clock.now();
        let Served::Owner(owner) = &mut self.session else {
            return None;
        };
        let opened = owner.opened.as_mut()?;
        if was == ServerWas::Called
            && let Some(mark) = opened.fresh_mark(&self.state_dir, now)
        {
            return Some(mark.id);
        }
        opened.server_was(was, &mut self.store, &self.state_dir, now)
    }

    pub fn leave_the_opened_session(&mut self) {
        if let Served::Owner(owner) = &self.session
            && let Some(opened) = &owner.opened
        {
            opened.server_left(&mut self.store, &self.state_dir, self.clock.now());
        }
    }

    pub fn stop_owner_jobs(&mut self) -> anyhow::Result<()> {
        if let Served::Owner(owner) = &self.session {
            let scope = owner.scope.clone();
            scope.stop_started(&mut self.runner())?;
        }
        Ok(())
    }

    fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            if message.get("result").is_some() || message.get("error").is_some() {
                return None;
            }
            return Some(error_reply(
                id,
                RpcError {
                    code: INVALID_REQUEST,
                    message: String::from("a request needs a method"),
                },
            ));
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                self.instructions_unheard = false;
                Ok(self.initialize(&params))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.offer_tools()),
            "tools/call" => self.call(&params),
            other => Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!(
                    "no method {other}: this server answers initialize, ping, tools/list and tools/call"
                ),
            }),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => error_reply(id, error),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = asked
            .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": self.factory, "version": env!("CARGO_PKG_VERSION") },
            "instructions": self.instructions(),
        })
    }

    fn instructions(&self) -> String {
        match &self.session {
            Served::Lane(scope) => format!(
                "The harness's tools for unit {} ({}) at attempt {}. End the {} with submit.\n{GITHUB_READ_RULE}",
                scope.unit.id,
                scope.unit.title,
                scope.attempt,
                scope.submitter.kind()
            ),
            Served::Owner(owner) => owner.instructions.clone(),
        }
    }

    fn offer_tools(&self) -> Value {
        let tools = self.tool_list();
        let names: Value = tools.iter().map(|tool| tool["name"].clone()).collect();
        let tools = Value::from(tools);
        let tool_bytes = tools.to_string().len();
        let instruction_bytes = self.instructions().len();
        let (build, build_unread) = match os::Build::running() {
            Ok(build) => (Some(build.hex().to_owned()), None),
            Err(error) => (None, Some(error.to_string())),
        };
        match &self.session {
            Served::Lane(scope) => tracing::info!(
                name: "tools.offered",
                unit = scope.unit.id.0,
                attempt = scope.attempt,
                effect = scope.effect,
                kind = scope.submitter.kind(),
                tools = %names,
                tool_bytes,
                instruction_bytes,
                build,
                build_unread,
                "tools.offered"
            ),
            Served::Owner(owner) => tracing::info!(
                name: "tools.offered",
                owner_session = owner.scope.server,
                kind = Submitter::Session.kind(),
                tools = %names,
                tool_bytes,
                instruction_bytes,
                build,
                build_unread,
                "tools.offered"
            ),
        }
        json!({ "tools": tools })
    }

    fn tool_list(&self) -> Vec<Value> {
        let mut tools = match &self.session {
            Served::Lane(scope) => self.lane_tools(scope),
            Served::Owner(owner) => self.owner_tools(owner),
        };
        tools.extend(self.factory_tools().map(factory_tool_json));
        if let Some(copied_for) = self.proves_new_tests_for() {
            tools.push(crate::new_tests::tool(&copied_for, self.job_targets));
        }
        if self.offers(NEEDED_CHECKS_TOOL) {
            tools.push(crate::needed_checks::tool());
        }
        if self.offers(VERIFIED_TOOL) {
            tools.push(crate::verified::tool());
        }
        if self.offers(HAND_OVER_TOOL) {
            tools.push(json!({
                "name": HAND_OVER_TOOL,
                "description": "Hand an open pull request to the stack lander, instead of merging it. It merges the pull request with the others that wait, checks them together and lands them, so run no full check first. Push every commit before the call: a later push does not land until it is handed over again. The answer says when no stack lander runs. If the pull request conflicts or fails the check, a comment on it says why, and no unit fixes it.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "number": {"type": "integer", "minimum": 1, "description": "The pull request's number"}
                    },
                    "required": ["number"],
                    "additionalProperties": false
                }
            }));
        }
        tools.push(json!({
            "name": GITHUB_READ_TOOL,
            "description": "Read an issue or pull request with its comments, or the failed log of a GitHub Actions job in this checkout's repository. Text by accounts the factory does not read is left out, and leftOut says how much. During a rate limit wait the answer says when to try again.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["issue", "pr", "job"]},
                    "number": {"type": "integer", "minimum": 1, "description": "Issue or pull request number, or Actions job ID"}
                },
                "required": ["kind", "number"],
                "additionalProperties": false
            }
        }));
        tools
    }

    fn factory_tools(&self) -> impl Iterator<Item = &SessionTool> {
        self.tools
            .iter()
            .filter(|tool| tool.call.is_offered_to(&self.session))
    }

    fn owner_tools(&self, owner: &OwnerSession) -> Vec<Value> {
        if owner.taking.is_some() {
            return self.taking_tools(owner);
        }
        let mut tools = vec![past_answers_tool()];
        if !owner.scope.may_run.is_empty() {
            tools.push(run_check_tool(
                &format!(
                    "Run a named check on this checkout as it stands. {}",
                    owner_checks_words(&owner.scope)
                ),
                Some(owner.scope.check_names()),
            ));
        }
        if !owner.scope.may_start.is_empty() {
            tools.push(start_job_tool(
                format!(
                    "Start one of the jobs this session may start, in this checkout, as a job of its own under its time limit, so it waits for memory and slots. Answers with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends. Jobs: {}.",
                    listed_runs(&owner.scope.may_start)
                ),
                owner.scope.job_names(),
                self.job_targets,
            ));
            tools.push(job_tool(
                "See how a job this session started is going. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is and how that output ends, or that it is still running. Never poll a job with sleep in Bash.",
            ));
        }
        tools
    }

    fn taking_tools(&self, owner: &OwnerSession) -> Vec<Value> {
        let own_jobs = match owner.scope.may_start.as_slice() {
            [] => String::new(),
            runs => format!(" This session's own jobs: {}.", listed_runs(runs)),
        };
        let own_checks = match owner.scope.may_run.as_slice() {
            [] => String::new(),
            _ => format!(
                " While this session holds no unit, it runs a check on this checkout as it stands. {}",
                owner_checks_words(&owner.scope)
            ),
        };
        vec![
            take_tool(),
            owners_submit_tool(),
            run_check_tool(
                &format!(
                    "{}{own_checks}",
                    unit_checks_words("Use the check name from the prompt after take.")
                ),
                None,
            ),
            json!({
                "name": READ_INPUTS_TOOL,
                "description": "Return every input the program gathered for the unit this session took, in one call, when its prompt names inputs to read.",
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            }),
            past_answers_tool(),
            named_job_tool(
                format!(
                    "Start a job by name, as a job of its own under its time limit. Names listed in the taken unit's prompt run in its work tree, even if also listed here. Other names run in the owner's checkout. Answers with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. A unit's job is stopped when submit is called, unless submit says waits on it, and this session's own when the session ends.{own_jobs}"
                ),
                json!({ "type": "string", "description": "Which job to start" }),
                self.job_targets,
            ),
            job_tool(
                "See how a job this session started is going. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is and how that output ends, or that it is still running. Never poll a job with sleep in Bash.",
            ),
        ]
    }

    fn lane_tools(&self, scope: &SessionScope) -> Vec<Value> {
        let mut tools = vec![self.submit_tool(scope)];
        let checks = &scope.ask.may_run;
        if !checks.is_empty() {
            let listed: Vec<String> = checks
                .iter()
                .map(|check| {
                    let builds = check
                        .keyed
                        .as_ref()
                        .map(lane::Keyed::used_names)
                        .unwrap_or_default();
                    let uses = if builds.is_empty() {
                        String::new()
                    } else {
                        format!(
                            ", using the builds {}, which are built first where missing and kept for the gate",
                            builds.join(", ")
                        )
                    };
                    format!(
                        "{}: `{}`, limit {:#}{uses}",
                        check.name,
                        lane::shell_join(&check.command),
                        check.time_limit
                    )
                })
                .collect();
            tools.push(run_check_tool(
                &unit_checks_words(&format!("Checks: {}.", listed.join("; "))),
                Some(scope.check_names()),
            ));
        }
        if !scope.ask.read_first.is_empty() {
            let names: Vec<String> = scope
                .ask
                .read_first
                .iter()
                .map(|gathered| gathered.relative_path().display().to_string())
                .collect();
            tools.push(json!({
                "name": READ_INPUTS_TOOL,
                "description": format!(
                    "Return every input the harness gathered for this unit before the session started, in one call: {}.",
                    names.join(", ")
                ),
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            }));
        }
        if scope.submitter == Submitter::Session {
            tools.push(past_answers_tool());
            tools.push(json!({
                "name": ASK_OWNER_TOOL,
                "description": "Ask the owner a question this work cannot go on without. Returns the question's id at once; the owner answers later. Then finish what does not depend on the answer and submit needs: the harness keeps the work tree for when the answer comes. A question whose title matches one already open is not asked twice: you get the open one's id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "question": {
                            "type": "string",
                            "description": "The question, in one line the owner can answer without reading the code"
                        },
                        "detail": {
                            "type": "string",
                            "description": "What the owner needs to know to answer: what you found, and what each answer would mean for the work"
                        },
                        "options": {
                            "type": "array",
                            "description": "The choices, none or at least two; with none, the owner answers in words",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "key": { "type": "string", "description": "A short key in lowercase letters, digits and dashes" },
                                    "label": { "type": "string", "description": "The choice in a few words" },
                                    "changes": { "type": "string", "description": "What choosing it changes in the work" }
                                },
                                "required": ["key", "label", "changes"],
                                "additionalProperties": false
                            }
                        },
                        "default": {
                            "type": "string",
                            "description": "The key of the option you would pick"
                        }
                    },
                    "required": ["question"],
                    "additionalProperties": false
                }
            }));
        }
        if offers_jobs(scope) {
            tools.push(start_job_tool(
                format!(
                    "Start one of the jobs this session may start, in the work tree, as a job of its own under its time limit, and answer with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends, unless the session submits waits on it: then it keeps running, the session ends, and the next session continues it with how the job ended. Jobs: {}.",
                    listed_runs(&scope.ask.may_start)
                ),
                scope.job_names(),
                self.job_targets,
            ));
            tools.push(job_tool(
                "See how a job this session started is going. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is and how that output ends, or that it is still running. Never poll a job with sleep in Bash: when there is nothing left to do until it ends, submit waits with its id.",
            ));
        }
        tools
    }

    fn submit_tool(&self, scope: &SessionScope) -> Value {
        let outcomes: Vec<&str> = outcomes(scope).into_iter().map(Submitted::stored).collect();
        match scope.submitter {
            Submitter::Session if offers_jobs(scope) => json!({
                "name": SUBMIT_TOOL,
                "description": "End this session: record how it ended, then stop. Call it once, as your last action: once it is called the session is over, and a session that keeps running after it is stopped. Leave the final commit to the harness after done.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "outcome": {
                            "type": "string",
                            "enum": outcomes,
                            "description": "done: the work is done. cant: it cannot be done. needs: the owner must decide something first. hands_back: try it again later. waits: nothing is left to do until the job named by job ends; the session is continued then."
                        },
                        "report": {
                            "type": "string",
                            "description": "What was done, why it cannot be done, the question for the owner, why to try later, or what you will do with the job's result"
                        },
                        "job": {
                            "type": "integer",
                            "description": "For waits only: the id of the job this session started to wait on"
                        }
                    },
                    "required": ["outcome", "report"],
                    "additionalProperties": false
                }
            }),
            Submitter::Session => json!({
                "name": SUBMIT_TOOL,
                "description": "End this session: record how it ended, then stop. Call it once, as your last action: once it is called the session is over, and a session that keeps running after it is stopped. Leave the final commit to the harness after done.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "outcome": {
                            "type": "string",
                            "enum": outcomes,
                            "description": "done: the work is done. cant: it cannot be done. needs: the owner must decide something first. hands_back: try it again later."
                        },
                        "report": {
                            "type": "string",
                            "description": "What was done, why it cannot be done, the question for the owner, or why to try later"
                        }
                    },
                    "required": ["outcome", "report"],
                    "additionalProperties": false
                }
            }),
            Submitter::Review => {
                let (outcome, report) = match scope.may_ask_for_another_approach {
                    true => (
                        "pass: the work is right as it is. fix: it needs changes before it lands. another_approach: the design is wrong, so the work starts over from the base branch.",
                        "For pass: what you checked. For another_approach: why repairing this code will not do, and what a new try has to do differently",
                    ),
                    false => (
                        "pass: the work is right as it is. fix: it needs changes before it lands.",
                        "For pass only: what you checked",
                    ),
                };
                json!({
                    "name": SUBMIT_TOOL,
                    "description": "End this review: record its verdict, then stop. Call it once, as your last action: once it is called the review is over. A review only reads: a change to the work tree is undone and the review counts for nothing.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "outcome": {
                                "type": "string",
                                "enum": outcomes,
                                "description": outcome
                            },
                            "report": {
                                "type": "string",
                                "description": report
                            },
                            "findings": {
                                "type": "array",
                                "description": "For fix only: each finding by itself",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "kind": {
                                            "type": "string",
                                            "enum": FindingKind::ALL.map(FindingKind::name),
                                            "description": "new: the last fix caused it, or an earlier review asked for it and it is still open. asked_for: something the work was asked to do is missing, or something that worked before the change is broken. further: anything else that was already there when an earlier review looked."
                                        },
                                        "asked_before": {
                                            "type": "boolean",
                                            "description": "Whether an earlier review of this work asked for it and it is still open"
                                        },
                                        "finding": {
                                            "type": "string",
                                            "description": "Where, what is wrong, and why"
                                        }
                                    },
                                    "required": ["kind", "asked_before", "finding"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        "required": ["outcome"],
                        "additionalProperties": false
                    }
                })
            }
        }
    }

    fn offers(&self, name: &str) -> bool {
        if name == GITHUB_READ_TOOL {
            return true;
        }
        if name == NEW_TESTS_TOOL {
            return self.proves_new_tests_for().is_some();
        }
        if name == NEEDED_CHECKS_TOOL || name == VERIFIED_TOOL {
            return matches!(&self.session, Served::Owner(owner) if !owner.scope.may_run.is_empty());
        }
        if name == HAND_OVER_TOOL {
            return matches!(&self.session, Served::Owner(owner) if owner.hands_over_to.is_some());
        }
        let factory_tool = || self.factory_tools().any(|tool| tool.name == name);
        match &self.session {
            Served::Lane(scope) => match name {
                SUBMIT_TOOL => true,
                RUN_CHECK_TOOL => !scope.ask.may_run.is_empty(),
                READ_INPUTS_TOOL => !scope.ask.read_first.is_empty(),
                ASK_OWNER_TOOL | PAST_ANSWERS_TOOL => scope.submitter == Submitter::Session,
                START_JOB_TOOL | JOB_TOOL => offers_jobs(scope),
                _ => factory_tool(),
            },
            Served::Owner(owner) if owner.taking.is_some() => match name {
                TAKE_TOOL | SUBMIT_TOOL | RUN_CHECK_TOOL | READ_INPUTS_TOOL | PAST_ANSWERS_TOOL
                | START_JOB_TOOL | JOB_TOOL => true,
                _ if lane::HARNESS_TOOLS.contains(&name) => false,
                _ => factory_tool(),
            },
            Served::Owner(owner) => match name {
                PAST_ANSWERS_TOOL => true,
                RUN_CHECK_TOOL => !owner.scope.may_run.is_empty(),
                START_JOB_TOOL | JOB_TOOL => !owner.scope.may_start.is_empty(),
                _ if lane::HARNESS_TOOLS.contains(&name) => false,
                _ => factory_tool(),
            },
        }
    }

    fn call(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !self.offers(&name) {
            let offered: Vec<Value> = self
                .tool_list()
                .into_iter()
                .map(|tool| tool["name"].clone())
                .collect();
            return Err(RpcError {
                code: INVALID_PARAMS,
                message: format!(
                    "no tool named {name:?}: this session's tools are {}",
                    Value::from(offered)
                ),
            });
        }
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let span = match &self.session {
            Served::Lane(scope) => tracing::info_span!(
                "tool",
                unit = scope.unit.id.0,
                attempt = scope.attempt,
                effect = scope.effect,
                tool = name
            ),
            Served::Owner(owner) => {
                tracing::info_span!("tool", owner_session = owner.scope.server, tool = name)
            }
        };
        let _entered = span.enter();
        self.opened_session_was(ServerWas::Called);
        let owners = matches!(self.session, Served::Owner(_));
        let answer = match name.as_str() {
            GITHUB_READ_TOOL => self.github_read(arguments),
            HAND_OVER_TOOL => self.hand_over(arguments),
            TAKE_TOOL => self.take(arguments),
            SUBMIT_TOOL if owners => self.owners_submit(arguments),
            SUBMIT_TOOL => self.submit(arguments),
            RUN_CHECK_TOOL => self.run_check(arguments),
            READ_INPUTS_TOOL => self.read_inputs(),
            ASK_OWNER_TOOL => self.ask_owner(arguments),
            PAST_ANSWERS_TOOL => self.past_answers(arguments),
            START_JOB_TOOL => self.start_job(arguments),
            JOB_TOOL => self.job(arguments),
            NEW_TESTS_TOOL => self.new_tests(arguments),
            NEEDED_CHECKS_TOOL => self.needed_checks(),
            VERIFIED_TOOL => self.verified(arguments),
            _ => self.factory_tool(&name, &arguments),
        }
        .within_limit();
        match &self.session {
            Served::Lane(scope) => tracing::info!(
                name: "tool.called",
                unit = scope.unit.id.0,
                attempt = scope.attempt,
                effect = scope.effect,
                tool = name,
                refused = answer.refused,
                bytes = answer.text.len(),
                left_out_bytes = answer.left_out_bytes,
                "tool.called"
            ),
            Served::Owner(owner) => tracing::info!(
                name: "tool.called",
                owner_session = owner.scope.server,
                tool = name,
                refused = answer.refused,
                bytes = answer.text.len(),
                left_out_bytes = answer.left_out_bytes,
                "tool.called"
            ),
        }
        let mut content = vec![json!({ "type": "text", "text": answer.text })];
        if std::mem::take(&mut self.instructions_unheard) {
            content.push(json!({ "type": "text", "text": unheard(&self.instructions()) }));
        }
        Ok(json!({ "content": content, "isError": answer.refused }))
    }

    fn submit(&mut self, arguments: Value) -> Answer {
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let outcomes = outcomes(scope);
        let names: Vec<&str> = outcomes.iter().map(|outcome| outcome.stored()).collect();
        let offered = match names.split_last() {
            Some((last, [])) => (*last).to_owned(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
        let report = match scope.may_ask_for_another_approach {
            true => {
                "report, what you checked for pass, or for another_approach why repairing this code will not do and what a new try has to do differently"
            }
            false => "report, what you checked, for pass only",
        };
        let shape = match offers_jobs(scope) {
            _ if scope.submitter == Submitter::Review => format!(
                "submit takes outcome, one of {offered}; {report}; and findings, for fix only: a list of findings, each with kind (new, asked_for or further), asked_before (true or false) and finding, its words"
            ),
            true => format!(
                "submit takes outcome, one of {offered}; report, the text for that outcome; and, for waits only, job, the id of a job this session started"
            ),
            false => format!(
                "submit takes outcome, one of {offered}, and report, the text for that outcome"
            ),
        };
        let args: SubmitArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Some(outcome) =
            Submitted::from_stored(&args.outcome).filter(|outcome| outcomes.contains(outcome))
        else {
            return Answer::refused(format!("{shape}: {:?} is not an outcome", args.outcome));
        };
        let report = match (outcome, args.report) {
            (Submitted::Fix, None) => {
                return match lane::submit_fix(
                    &mut self.store,
                    scope.unit.id,
                    scope.attempt,
                    scope.effect,
                    &args.findings,
                    self.clock.now(),
                ) {
                    Ok(()) => Answer::ok(
                        crate::commands::Submitted {
                            unit: scope.unit.id,
                            attempt: scope.attempt,
                            outcome: outcome.stored(),
                            waits_on: Vec::new(),
                        }
                        .human(),
                    ),
                    Err(error) => Answer::refused(format!("{shape}: {error}")),
                };
            }
            (Submitted::Fix, Some(_)) => {
                return Answer::refused(format!(
                    "{shape}: fix takes no report, so give what it says as findings"
                ));
            }
            (_, Some(_)) if !args.findings.is_empty() => {
                return Answer::refused(format!(
                    "{shape}: findings go with fix only, not with {}",
                    outcome.stored()
                ));
            }
            (_, None) => return Answer::refused(format!("{shape}: missing field `report`")),
            (_, Some(report)) => report,
        };
        match (outcome, args.job) {
            (Submitted::Waits, None) => {
                return Answer::refused(format!("{shape}: waits names the job to wait on"));
            }
            (Submitted::Waits, Some(job)) => {
                return match lane::submit_waits(
                    &mut self.store,
                    scope.unit.id,
                    scope.attempt,
                    scope.effect,
                    jobs::JobId(job),
                    &report,
                    self.clock.now(),
                ) {
                    Ok(()) => Answer::ok(format!(
                        "recorded waits on job {job} for unit {} at attempt {}: the session is over, so stop now. The job keeps running, and this session is continued once it ends.",
                        scope.unit.id, scope.attempt
                    )),
                    Err(error) => Answer::refused(error.to_string()),
                };
            }
            (_, Some(_)) => {
                return Answer::refused(format!(
                    "{shape}: job goes with waits only, not with {}",
                    outcome.stored()
                ));
            }
            (_, None) => {}
        }
        match lane::submit(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            outcome,
            &report,
            self.clock.now(),
        ) {
            Ok(waits_on) => Answer::ok(
                crate::commands::Submitted {
                    unit: scope.unit.id,
                    attempt: scope.attempt,
                    outcome: outcome.stored(),
                    waits_on: waits_on
                        .iter()
                        .map(crate::commands::SubmittedQuestion::of)
                        .collect(),
                }
                .human(),
            ),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn unit_scope(&mut self) -> Result<SessionScope, String> {
        match &self.session {
            Served::Lane(scope) => Ok((**scope).clone()),
            Served::Owner(owner) if owner.taking.is_some() => self.owners_unit_scope(),
            Served::Owner(_) => Err(String::from(NEEDS_A_UNIT)),
        }
    }

    fn run_check(&mut self, arguments: Value) -> Answer {
        if let Served::Owner(owner) = &self.session
            && !owner.scope.may_run.is_empty()
        {
            match self.hold() {
                Ok(None) => return self.run_owner_check(arguments),
                Ok(Some(_)) => {}
                Err(text) => return Answer::refused(text),
            }
        }
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("run_check {text}")),
        };
        let ask = match run_ask(arguments, &scope.check_names()) {
            Ok(ask) => ask,
            Err(text) => return Answer::refused(text),
        };
        let mut unanswered = std::mem::take(&mut self.unanswered);
        let ran = scope.run_check(&mut self.runner(), &ask, &mut unanswered);
        self.unanswered = unanswered;
        match ran {
            Ok(run) => Answer::ok(run.in_words()),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn run_owner_check(&mut self, arguments: Value) -> Answer {
        let Served::Owner(owner) = &mut self.session else {
            return Answer::refused(format!("run_check {NEEDS_A_UNIT}"));
        };
        let scope = owner.scope.clone();
        let takes_units = owner.taking.is_some();
        let names = scope.check_names();
        let ask = match run_ask(arguments, &names) {
            Ok(ask) => ask,
            Err(text) => return Answer::refused(text),
        };
        if takes_units && !names.contains(&ask.check.as_str()) {
            return Answer::refused(format!(
                "with no unit, run_check's check is one of: {}. The check {:?} {}",
                names.join(", "),
                ask.check,
                self.no_unit_words()
            ));
        }
        let mut checks = std::mem::take(&mut owner.checks);
        let mut unanswered = std::mem::take(&mut self.unanswered);
        let ran = scope.run_check(&mut self.runner(), &ask, &mut checks, &mut unanswered);
        self.unanswered = unanswered;
        if let Served::Owner(owner) = &mut self.session {
            owner.checks = checks;
        }
        match ran {
            Ok(run) => {
                if let lane::OwnerCheckRun::Running { check, job, .. } = &run {
                    self.remember_started(check, *job);
                }
                Answer::ok(run.in_words())
            }
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    pub(crate) fn runner(&mut self) -> CheckRunner<'_> {
        CheckRunner {
            store: &mut self.store,
            os: self.os,
            clock: self.clock,
            state_dir: &self.state_dir,
            passed_env: &self.passed_env,
            memory_reserve: self.memory_reserve,
            machine_file: self.machine_file.as_deref(),
            stop_timeout: self.stop_timeout,
            poll: self.poll,
            room_poll: self.room_poll,
            prepare: self.prepare,
            max_attempts: self.max_attempts,
        }
    }

    fn held_scope(&mut self) -> Option<SessionScope> {
        match &self.session {
            Served::Owner(owner) if owner.taking.is_some() => self.owners_unit_scope().ok(),
            _ => None,
        }
    }

    fn start_job(&mut self, arguments: Value) -> Answer {
        let held = self.held_scope();
        let mut names = match &self.session {
            Served::Lane(scope) => scope.job_names().join(", "),
            Served::Owner(owner) => owner.scope.job_names().join(", "),
        };
        if let Some(held) = &held {
            names = [held.job_names().join(", "), names]
                .into_iter()
                .filter(|listed| !listed.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
        }
        let shape = format!("start_job takes name, one of: {names}");
        let args: StartJobArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let holding = held.clone();
        let held = held.filter(|held| held.job_names().contains(&args.name.as_str()));
        let dir = match (&held, &self.session) {
            (Some(scope), _) => &scope.workspace,
            (None, Served::Lane(scope)) => &scope.workspace,
            (None, Served::Owner(owner)) => &owner.scope.checkout,
        };
        let asked = TargetOf {
            tool: START_JOB_TOOL,
            what: "job",
            name: &args.name,
            target: args.target.as_deref(),
        };
        let more = match target_args(self.job_targets, &asked, dir) {
            Ok(more) => more,
            Err(why) => return Answer::refused(why),
        };
        let (name, wait) = (&args.name, DEFAULT_CHECK_WAIT);
        if let Some(held) = held {
            return match held.start_job_with(&mut self.runner(), name, &more, wait) {
                Ok(started) => Answer::ok(
                    started.in_taken_unit_words(&self.background_wait(&started, holding.as_ref())),
                ),
                Err(error) => Answer::refused(error.to_string()),
            };
        }
        let answer = match &self.session {
            Served::Lane(scope) => {
                let scope = scope.clone();
                scope
                    .start_job_with(&mut self.runner(), name, &more, wait)
                    .map(|started| started.in_words())
            }
            Served::Owner(owner) => {
                let scope = owner.scope.clone();
                let started = scope.start_job_with(&mut self.runner(), name, &more, wait);
                if let Ok(lane::JobStart::Started { name, job, .. }) = &started {
                    self.remember_started(name, *job);
                }
                started.map(|started| {
                    started.in_owner_words(&self.background_wait(&started, holding.as_ref()))
                })
            }
        };
        match answer {
            Ok(text) => Answer::ok(text),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn background_wait(
        &mut self,
        started: &lane::JobStart,
        holding: Option<&SessionScope>,
    ) -> String {
        let own = match &self.session {
            Served::Owner(owner) => Some(owner.scope.clone()),
            Served::Lane(_) => None,
        };
        let state_dir =
            std::path::absolute(&self.state_dir).unwrap_or_else(|_| self.state_dir.clone());
        let wf = [
            os::executable().map_or_else(
                |_| self.factory.to_owned(),
                |exe| exe.to_string_lossy().into_owned(),
            ),
            String::from("--quiet"),
            String::from("--state-dir"),
            state_dir.to_string_lossy().into_owned(),
        ];
        let runner = &mut self.runner();
        let mut running: BTreeSet<jobs::JobId> = started.job().into_iter().collect();
        for found in [
            own.map(|scope| scope.running(runner)),
            holding.map(|scope| scope.running(runner)),
        ]
        .into_iter()
        .flatten()
        {
            match found {
                Ok(found) => running.extend(found),
                Err(error) => tracing::warn!(
                    name: "mcp.running_jobs_not_listed",
                    why = %error,
                    "mcp.running_jobs_not_listed"
                ),
            }
        }
        lane::background_wait(&wf, &running)
    }

    pub(crate) fn remember_started(&mut self, run: &str, job: jobs::JobId) {
        let loaded = self
            .store
            .sql()
            .map_err(jobs::Error::from)
            .and_then(|conn| jobs::load_job(conn, job));
        let Served::Owner(owner) = &mut self.session else {
            return;
        };
        match loaded {
            Ok(loaded) if !owner.started.iter().any(|started| started.job == job) => {
                owner.started.push(StartedHere {
                    run: run.to_owned(),
                    job,
                    unit: loaded.name,
                });
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(
                name: "mcp.started_job_not_remembered",
                job = job.0,
                why = %error,
                "mcp.started_job_not_remembered"
            ),
        }
    }

    fn job(&mut self, arguments: Value) -> Answer {
        let shape = format!(
            "job takes id, the id start_job answered, and wait_seconds, from 0 to {}",
            MAX_CHECK_WAIT.as_secs()
        );
        let args: JobArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let wait = match crate::owner_take::waited(args.wait_seconds, &shape) {
            Ok(wait) => wait,
            Err(text) => return Answer::refused(text),
        };
        let id = jobs::JobId(args.id);
        let held = self.held_scope();
        let mut unanswered = std::mem::take(&mut self.unanswered);
        if let Some(held) = held {
            match held.job(&mut self.runner(), id, wait, &mut unanswered) {
                Err(lane::Error::NotStartedBySession { .. }) => {}
                answered => {
                    self.unanswered = unanswered;
                    return match answered {
                        Ok(now) => Answer::ok(now.in_taken_unit_words()),
                        Err(error) => Answer::refused(error.to_string()),
                    };
                }
            }
        }
        let answer = match &self.session {
            Served::Lane(scope) => {
                let scope = scope.clone();
                scope
                    .job(&mut self.runner(), id, wait, &mut unanswered)
                    .map(|now| now.in_words())
            }
            Served::Owner(owner) => {
                let scope = owner.scope.clone();
                scope
                    .job(&mut self.runner(), id, wait, &mut unanswered)
                    .map(|now| now.in_owner_words())
            }
        };
        self.unanswered = unanswered;
        match answer {
            Ok(text) => Answer::ok(text),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn ask_owner(&mut self, arguments: Value) -> Answer {
        let shape = "ask_owner takes question, the question in one line; detail, what the owner needs to know; options, none or at least two of {key, label, changes}; and default, the key you would pick";
        let args: AskOwnerArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let asked = OwnerQuestion {
            question: args.question.trim().to_owned(),
            detail: args.detail,
            options: args.options,
            default: args.default,
        };
        match lane::ask_owner(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            &asked,
            self.clock.now(),
        ) {
            Ok(tracker::Asked::New(question)) => Answer::ok(format!(
                "asked the owner {} {:?}. Finish what does not depend on the answer, then submit needs: the harness keeps the work tree for when the answer comes.",
                question.reference(),
                question.title
            )),
            Ok(tracker::Asked::AlreadyOpen(question)) => Answer::ok(format!(
                "not asked again: {} {:?} already asks this and is still open, so this session waits on it too. Finish what does not depend on the answer, then submit needs.",
                question.reference(),
                question.title
            )),
            Err(error @ lane::Error::Tracker(_)) => Answer::refused(format!("{shape}: {error}")),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn github_read(&self, arguments: Value) -> Answer {
        let args: GithubReadArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "github_read takes kind (issue, pr or job) and number: {error}"
                ));
            }
        };
        if args.number == 0 {
            return Answer::refused(String::from("give github_read a positive number"));
        }
        match lane::KeptTexts::in_state_dir(&self.state_dir) {
            Ok(None) => {}
            Ok(Some(kept)) => {
                return kept
                    .answer(args.kind, args.number)
                    .map_or_else(Answer::refused, Answer::ok);
            }
            Err(why) => return Answer::refused(why),
        }
        let dir = match &self.session {
            Served::Lane(scope) => &scope.workspace,
            Served::Owner(owner) => &owner.scope.checkout,
        };
        match lane::github_read(&self.gh, dir, args.kind, args.number) {
            Ok(log) if args.kind == GithubRead::Job => Answer::log(log),
            Ok(text) => Answer::ok(text),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn hand_over(&self, arguments: Value) -> Answer {
        let args: HandOverArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "hand_over takes number, the pull request's: {error}"
                ));
            }
        };
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(String::from("only a session outside any unit hands over"));
        };
        let Some(repo) = &owner.hands_over_to else {
            return Answer::refused(crate::stack_lander::NOT_SET_UP.to_owned());
        };
        match lane::hand_over(&self.gh, repo, args.number, self.clock.now()) {
            Ok(Ok(handed)) => Answer::ok(handed.human()),
            Ok(Err(why)) => Answer::refused(why),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn past_answers(&mut self, arguments: Value) -> Answer {
        let args: PastAnswersArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "past_answers takes exactly one of words or query: {error}"
                ));
            }
        };
        let searching = match self.unit_held() {
            Ok(unit) => unit,
            Err(text) => return Answer::refused(text),
        };
        let found = match lane::past_answers(&self.store, &args.words) {
            Ok(found) => found,
            Err(error) => return Answer::refused(error.to_string()),
        };
        if found.is_empty() {
            return Answer::ok(format!(
                "no answered or withdrawn question matches {:?}",
                args.words
            ));
        }
        let shown: Result<Vec<String>, String> = found
            .iter()
            .take(PAST_ANSWERS_SHOWN)
            .map(|question| {
                let mut text = format!(
                    "{} {:?}: {}",
                    question.reference(),
                    question.title,
                    question.resolution_text().unwrap_or_default()
                );
                if let Some(chosen) = chosen_option(question) {
                    text.push_str(&format!(" ({}: {})", chosen.label, chosen.changes));
                }
                if !question.detail.is_empty() {
                    text.push_str(&format!("\n  asked with: {}", question.detail));
                }
                text.push_str(&format!("\n  {}", self.asked_for(question, searching)?));
                Ok(text)
            })
            .collect();
        let shown = match shown {
            Ok(shown) => shown,
            Err(text) => return Answer::refused(text),
        };
        let more = found.len().saturating_sub(PAST_ANSWERS_SHOWN);
        let mut text = shown.join("\n");
        if more > 0 {
            text.push_str(&format!(
                "\n{more} more match: narrow the words to see them"
            ));
        }
        Answer::ok(text)
    }

    fn unit_held(&mut self) -> Result<Option<UnitId>, String> {
        let holder = match &self.session {
            Served::Lane(scope) => return Ok(Some(scope.unit.id)),
            Served::Owner(owner) => owner
                .taking
                .as_ref()
                .and_then(|taking| taking.holder.clone()),
        };
        let Some(holder) = holder else {
            return Ok(None);
        };
        let held = Tracker::new(&mut self.store)
            .held_by(&holder)
            .map_err(|error| error.to_string())?;
        Ok(held.first().map(|claim| claim.unit.id))
    }

    fn asked_for(
        &mut self,
        question: &Question,
        searching: Option<UnitId>,
    ) -> Result<String, String> {
        let Some(asked) = question.asked_by else {
            return Ok(String::from("asked outside any unit"));
        };
        let (unit, _) = Tracker::new(&mut self.store)
            .show(asked.unit)
            .map_err(|error| error.to_string())?;
        let resolved = match &question.resolution {
            Some(Resolution::Withdrawn { .. }) => "question withdrawn for",
            Some(Resolution::Answered { .. }) | None => "answer given to",
        };
        let named = format!("{} (unit {})", unit.title, unit.id);
        Ok(match searching {
            Some(searching) if searching == unit.id => format!("{resolved} this unit, {named}"),
            Some(_) => format!("{resolved} another unit, {named}"),
            None => format!("{resolved} {named}; this session holds no unit"),
        })
    }

    fn read_inputs(&mut self) -> Answer {
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("read_inputs {text}")),
        };
        let mut answer = Answer::ok(String::new());
        for gathered in &scope.ask.read_first {
            let relative = gathered.relative_path();
            let path = scope.workspace.join(&relative);
            if gathered.is_picture() {
                let told = format!(
                    "A picture, which this tool cannot show: open {} with the tool that reads files, and look at it.\n",
                    path.display()
                );
                answer.push_input(&relative.display().to_string(), &told, path);
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    answer.push_input(&relative.display().to_string(), &content, path);
                }
                Err(error) => {
                    return Answer::refused(format!("cannot read {}: {error}", path.display()));
                }
            }
        }
        answer
    }

    fn answers_to(&self, unit: UnitId) -> Result<Vec<tracker::Answer>, tracker::Error> {
        tracker::answers(self.store.sql()?, unit)
    }

    fn factory_tool(&mut self, name: &str, arguments: &Value) -> Answer {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == name) else {
            return Answer::refused(format!("no tool named {name:?}"));
        };
        let answered = match (tool.call, &self.session) {
            (ToolFn::OnUnit(call) | ToolFn::OnWork(call), _) => self.unit_scope().map_or_else(
                |text| Err(format!("{name} {text}")),
                |scope| {
                    let answers = self
                        .answers_to(scope.unit.id)
                        .map_err(|error| format!("cannot read this unit's answers: {error}"))?;
                    call(
                        &ToolScope {
                            unit: &scope.unit,
                            attempt: scope.attempt,
                            submitter: scope.submitter,
                            session: &scope.session,
                            workspace: &scope.workspace,
                            answers: &answers,
                        },
                        arguments,
                    )
                },
            ),
            (ToolFn::Anywhere(call), session) => call(
                &Checkout {
                    root: match session {
                        Served::Lane(scope) => &scope.workspace,
                        Served::Owner(owner) => &owner.scope.checkout,
                    },
                    gh: &self.gh,
                    state_dir: &self.state_dir,
                },
                arguments,
            ),
        };
        match answered {
            Ok(text) => Answer::ok(text),
            Err(text) => Answer::refused(text),
        }
    }
}

pub struct OwnerRules<'a> {
    pub factory: &'a str,
    pub state_dir: &'a Path,
    pub command: &'a str,
    pub jobs: &'a [lane::Run],
    pub checks: &'a [lane::OwnerCheck],
    pub ground_rules: &'a [String],
    pub takes: Takes,
    pub other_code: Option<String>,
    pub hands_over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    NoPrograms,
    NoSessionId,
    Units,
}

pub fn holds_line(claim: &tracker::Claim) -> String {
    format!(
        "This session holds unit {} ({}) at attempt {}: call take with no unit to see what its program asks.",
        claim.unit.id, claim.unit.title, claim.attempt
    )
}

pub fn owner_instructions(rules: &OwnerRules<'_>) -> String {
    let heavy = match rules.jobs {
        [] => String::from(
            "A heavy command run here takes memory and slots the lanes count on, and this factory names none to start as a job: ask the owner before one.",
        ),
        jobs => format!(
            "Start a heavy command with start_job rather than in Bash, so the machine's memory and slots hold for everyone: {}.",
            jobs.iter()
                .map(|run| run.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let mut lines = vec![
        format!(
            "This is the repo of the wfactory factory {}, in a session its owner started.",
            rules.factory
        ),
        format!(
            "Lanes may be working right now, each in a work tree of its own: leave those, the state directory {} and the git refs under refs/wf/ alone.",
            rules.state_dir.display()
        ),
        heavy,
        GITHUB_READ_RULE.to_owned(),
        format!(
            "Jobs fill memory, not cores: once a fan-out is past its settle time, idle cores with nothing waiting in `{0} job room` mean wider or more jobs are yours to start, and a job refused or waiting while memory is available is a fault to fix then, not a status to report. `{0} job start --wait 8h` waits for room itself: never write a loop around start.",
            rules.command
        ),
        format!(
            "A slow command whose result depends only on its inputs, run again and again, belongs in the cache: the factory's code keeps it under a key wf hashes, and `{} cache --help` says how.",
            rules.command
        ),
        format!(
            "The factory's own commands: run `{} --help`.",
            rules.command
        ),
    ];
    if let Some(other_code) = &rules.other_code {
        lines.insert(1, other_code.clone());
    }
    if !rules.checks.is_empty() {
        lines.push(format!(
            "To judge a change made outside any unit, call run_check: it runs a check on this checkout as it stands and answers pass or fail. Call needed_checks to see which the change calls for, and verified for what did and did not pass on these files before you say the work is checked. The checks: {}.",
            rules
                .checks
                .iter()
                .map(|check| check.run.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if rules.hands_over {
        lines.push(String::from(HAND_OVER_RULE));
    }
    match rules.takes {
        Takes::NoPrograms => {}
        Takes::NoSessionId => lines.push(String::from(
            "This session cannot take one of the factory's units: neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set where its server runs.",
        )),
        Takes::Units => lines.push(String::from(
            "To work one of the factory's units in this session, call take with its id or key: the factory claims it for this session and runs its program here, and the program asks for the work through take and submit, then checks and lands it as it would a lane's.",
        )),
    }
    if !rules.ground_rules.is_empty() {
        lines.push(String::new());
        lines.extend(rules.ground_rules.iter().cloned());
    }
    lines.join("\n")
}

pub fn some_variables_missing(unit: bool, attempt: bool, effect: bool) -> String {
    let named = [
        (lane::WF_UNIT, unit),
        (lane::WF_ATTEMPT, attempt),
        (lane::WF_EFFECT, effect),
    ];
    let list = |set: bool| {
        named
            .iter()
            .filter(|(_, is_set)| *is_set == set)
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(" and ")
    };
    format!(
        "mcp has {} set but not {}: a lane's session sets all three and an owner's session none, so this one lost some",
        list(true),
        list(false)
    )
}

pub const NEEDS_A_UNIT: &str =
    "is for a session a lane started on a unit, and this session has none";

fn offers_jobs(scope: &SessionScope) -> bool {
    scope.submitter == Submitter::Session && !scope.ask.may_start.is_empty()
}

fn outcomes(scope: &SessionScope) -> Vec<Submitted> {
    scope
        .submitter
        .outcomes()
        .iter()
        .copied()
        .filter(|outcome| match outcome {
            Submitted::Waits => offers_jobs(scope),
            Submitted::AnotherApproach => scope.may_ask_for_another_approach,
            _ => true,
        })
        .collect()
}

fn listed_runs(runs: &[lane::Run]) -> String {
    runs.iter()
        .map(|run| {
            format!(
                "{}: `{}`, limit {:#}",
                run.name,
                lane::shell_join(&run.command),
                run.time_limit
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn factory_tool_json(tool: &SessionTool) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
    })
}

fn past_answers_tool() -> Value {
    json!({
        "name": PAST_ANSWERS_TOOL,
        "description": "Search the questions the owner has already answered or withdrawn, by words in their title, detail and the owner's note. Give the search terms as either words or query. Look here before asking the owner. The answer may already be given. Each hit names the unit that asked and says whether it is this session's: an answer given to another unit was about that unit's work.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "words": {
                    "type": "string",
                    "description": "Words to look for. A question matching more of them comes first."
                },
                "query": {
                    "type": "string",
                    "description": "Another name for words"
                }
            },
            "additionalProperties": false
        }
    })
}

fn run_ask(arguments: Value, names: &[&str]) -> Result<RunAsk, String> {
    let shape = format!(
        "run_check takes check, one of: {}; wait_seconds, from 0 to {}; and restart, true or false",
        names.join(", "),
        MAX_CHECK_WAIT.as_secs()
    );
    let args: RunCheckArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
    Ok(RunAsk {
        check: args.check,
        wait: crate::owner_take::waited(args.wait_seconds, &shape)?,
        restart: args.restart,
    })
}

fn unit_checks_words(checks: &str) -> String {
    format!(
        "Run a named check for the unit. {checks} If still running, call run_check again with the same check to keep waiting. Another call after a verdict starts a new run, unless the check already passed on the files as they stand, for any unit or in a session with none: then nothing starts and the answer names that run. Use the returned job's output path for earlier diagnostics. The answer says whether the gate can reuse the pass. Never poll with sleep in Bash."
    )
}

fn owner_checks_words(scope: &OwnerScope) -> String {
    let runs: Vec<lane::Run> = scope
        .may_run
        .iter()
        .map(|check| lane::Run::from(&check.run))
        .collect();
    format!(
        "Checks: {}. Each runs as a job of its own under its time limit, is stopped when this session ends, and answers passed, failed or no verdict. If still running, call run_check again with the same check to keep waiting. Another call after a verdict starts a new run, unless the latest pass or fail of the check on the files as they stand, uncommitted ones included and ignored ones left out, by any session or unit, is a pass: then nothing starts and the answer names that run. Never poll with sleep in Bash.",
        listed_runs(&runs)
    )
}

fn run_check_tool(description: &str, names: Option<Vec<&str>>) -> Value {
    let mut check = json!({"type": "string", "description": "Which check to run"});
    if let Some(names) = names {
        check["enum"] = json!(names);
    }
    json!({
        "name": RUN_CHECK_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "check": check,
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the check before answering; 0 starts it and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop an in-flight check and start over, for example after editing while it ran, or run a check again that already passed on these files. Leave false to keep waiting"
                }
            },
            "required": ["check"],
            "additionalProperties": false
        }
    })
}

fn start_job_tool(description: String, names: Vec<&str>, targets: &[JobTarget]) -> Value {
    let offered: Vec<JobTarget> = targets
        .iter()
        .filter(|target| names.contains(&target.job.as_str()))
        .cloned()
        .collect();
    named_job_tool(
        description,
        json!({ "type": "string", "enum": names, "description": "Which job to start" }),
        &offered,
    )
}

fn named_job_tool(description: String, name: Value, targets: &[JobTarget]) -> Value {
    let mut tool = json!({
        "name": START_JOB_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": { "name": name },
            "required": ["name"],
            "additionalProperties": false
        }
    });
    if !targets.is_empty() {
        let described: Vec<String> = targets
            .iter()
            .map(|target| format!("{} needs one: {}.", target.job, target.description))
            .collect();
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": format!("What the job runs on. {} Any other job takes none.", described.join(" "))
        });
    }
    tool
}

pub(crate) struct TargetOf<'a> {
    pub(crate) tool: &'a str,
    pub(crate) what: &'a str,
    pub(crate) name: &'a str,
    pub(crate) target: Option<&'a str>,
}

pub(crate) fn target_args(
    targets: &[JobTarget],
    asked: &TargetOf<'_>,
    dir: &Path,
) -> Result<Vec<String>, String> {
    let TargetOf {
        tool,
        what,
        name,
        target,
    } = asked;
    let takes = targets.iter().find(|takes| takes.job == *name);
    match (takes, target) {
        (None, None) => Ok(Vec::new()),
        (None, Some(_)) => Err(format!(
            "the {what} {name} takes no target: call {tool} with its name alone"
        )),
        (Some(takes), None) => Err(format!(
            "the {what} {name} needs a target: {}",
            takes.description
        )),
        (Some(takes), Some(target)) => (takes.args)(dir, target),
    }
}

fn job_tool(description: &str) -> Value {
    json!({
        "name": JOB_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {
                    "type": "integer",
                    "description": "The job's id, as start_job answered"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the job to end before answering; 0 answers at once"
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn chosen_option(question: &tracker::Question) -> Option<&QuestionOption> {
    match question.resolution.as_ref()? {
        tracker::Resolution::Answered {
            chosen: Some(key), ..
        } => question.option(key),
        _ => None,
    }
}

fn error_reply(id: Value, error: RpcError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": error.code, "message": error.message },
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};
    use lane::{
        Ask, Gh, HARNESS_TOOLS, OwnerScope, Repo, Run, RunCheck, SessionScope, Submitter,
        Unanswered,
    };
    use serde_json::{Value, json};
    use tracker::{Unit, UnitId};

    use super::{
        Checkout, MAX_TOOL_NAME, OwnerRules, OwnerSession, Served, Server, SessionTool, ToolFn,
        ToolScope, check_tools, owner_instructions, some_variables_missing,
    };
    use crate::describe::{OwnersSession, wf_tools};
    use crate::new_tests::Proving;
    use crate::owner_take::Taking;

    fn nothing(_: &ToolScope<'_>, _: &Value) -> Result<String, String> {
        Ok(String::new())
    }

    fn named(name: &str) -> SessionTool {
        SessionTool {
            name: name.to_owned(),
            description: String::from("Use it in a test"),
            input_schema: json!({"type": "object"}),
            call: ToolFn::OnUnit(nothing),
        }
    }

    #[test]
    fn a_factory_tool_needs_a_plain_name_of_its_own() {
        assert_eq!(MAX_TOOL_NAME, 55);
        assert!(check_tools(&[named("written_functions"), named("lookup")]).is_ok());
        let refused = |tools: &[SessionTool]| check_tools(tools).unwrap_err();
        assert!(refused(&[named("submit")]).contains("name of a harness tool"));
        assert!(refused(&[named("a"), named("a")]).contains("two factory tools"));
        for bad in ["", "has space", "dash-ed", &"x".repeat(56)] {
            assert!(refused(&[named(bad)]).contains("ASCII letters"), "{bad}");
        }
    }

    #[test]
    fn a_factory_tool_with_a_blank_description_is_refused_by_name() {
        for blank in ["", " \n\t"] {
            let undescribed = SessionTool {
                description: blank.to_owned(),
                ..named("lookup")
            };
            let refused = check_tools(&[named("count"), undescribed]).unwrap_err();
            assert!(
                refused.contains("\"lookup\"") && refused.contains("when to use"),
                "{refused}"
            );
        }
    }

    fn lane_session(submitter: Submitter, may_start: Vec<Run>) -> Served {
        let limit = SignedDuration::from_mins(1);
        let (may_run, read_first) = match submitter {
            Submitter::Review => Default::default(),
            Submitter::Session => (
                vec![gate()],
                vec![
                    serde_json::from_value(json!({"name": "assignment.json", "bytes": 2})).unwrap(),
                ],
            ),
        };
        Served::Lane(Box::new(SessionScope {
            submitter,
            may_ask_for_another_approach: false,
            unit: Unit {
                id: UnitId(1),
                title: String::from("a unit"),
                body: String::new(),
                kind: String::from("unit"),
                state: machines::unit::State::Claimed,
                attempt: 1,
                holder: None,
                lease_until: None,
                created_at: Timestamp::UNIX_EPOCH,
                refusals: 0,
                candidate: None,
                starts_from: None,
                payload: Value::Null,
                key: None,
                labels: Vec::new(),
                priority: 0,
            },
            attempt: 1,
            effect: 1,
            session: String::from("a session"),
            ask: Ask {
                prompt: String::new(),
                time_limit: limit,
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                may_run,
                may_prove: may_start.clone(),
                may_start,
                read_first,
                worker: None,
                continues: None,
                silent_after: None,
            },
            workspace: PathBuf::from("/work"),
        }))
    }

    fn owner_session(takes: bool) -> Served {
        Served::Owner(Box::new(OwnerSession {
            scope: OwnerScope::new(PathBuf::from("/repo"), vec![job()], None)
                .with_checks(vec![gate()]),
            instructions: String::new(),
            taking: takes.then(|| Taking {
                holder: None,
                lease: SignedDuration::from_mins(1),
                max_attempts: 1,
                handover: Arc::default(),
                program: None,
                no_program: None,
                kinds: Vec::new(),
                repo: Repo::new("/repo"),
                git_limit: Duration::from_secs(1),
                gh: Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH)),
                held_while_paused: None,
            }),
            started: Vec::new(),
            checks: lane::OwnerChecks::new(),
            repo: Repo::new("/repo"),
            session_lock: None,
            opened: None,
            hands_over_to: takes.then(|| Repo::new("/repo")),
        }))
    }

    fn gate() -> RunCheck {
        RunCheck {
            name: String::from("gate"),
            command: vec![String::from("true")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
        }
    }

    fn job() -> Run {
        Run {
            name: String::from("build"),
            command: vec![String::from("true")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }
    }

    fn serving<'a>(session: Served, state_dir: &Path, os: &'a os::Scripted) -> Server<'a> {
        Server {
            gh: Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH)),
            factory: "f",
            session,
            state_dir: state_dir.to_path_buf(),
            store: crate::commands::open_store(state_dir, Timestamp::UNIX_EPOCH).unwrap(),
            os,
            clock: &crate::SystemClock,
            tools: &[],
            job_targets: &[],
            passed_env: BTreeMap::new(),
            memory_reserve: 0,
            machine_file: None,
            stop_timeout: Duration::from_secs(1),
            poll: SignedDuration::from_secs(1),
            room_poll: SignedDuration::from_secs(1),
            max_attempts: 1,
            unanswered: Unanswered::new(),
            prepare: None,
            instructions_unheard: false,
            copies: lane::FilesCopies::new(),
            proving: Proving {
                in_owners_sessions: true,
                ..Proving::default()
            },
        }
    }

    fn every_job_runs() -> os::Scripted {
        let os = os::Scripted::new();
        os.on_start(|_| {
            vec![os::Observed::Running {
                pid: 9,
                memory_in_use: None,
            }]
        });
        os
    }

    fn waits_on(answer: &str) -> (Vec<i64>, Option<SignedDuration>) {
        use clap::Parser;

        let command = answer
            .split('`')
            .find(|quoted| quoted.contains(" job wait "))
            .unwrap_or_else(|| panic!("no command to run in the background: {answer}"));
        let words: Vec<&str> = command.split(' ').collect();
        assert!(Path::new(words[0]).is_absolute(), "{command}");
        let crate::cli::Command::Job(crate::cli::JobCommand::Wait { ids, timeout, .. }) =
            crate::cli::Cli::try_parse_from(words).unwrap().command
        else {
            panic!("{command}");
        };
        (ids, timeout)
    }

    #[test]
    fn each_start_in_an_owners_session_gives_one_command_that_waits_for_all_its_running_jobs() {
        for takes in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            let mut session = owner_session(takes);
            if let Served::Owner(owner) = &mut session {
                owner.scope.may_start = ["build", "lint", "docs"]
                    .map(|name| Run {
                        name: String::from(name),
                        command: vec![String::from(name)],
                        ..job()
                    })
                    .to_vec();
            }
            let mut server = serving(session, state.path(), &os);
            let mut start = |name: &str| {
                let answer = server.start_job(json!({"name": name})).within_limit();
                assert!(!answer.refused, "{}", answer.text);
                waits_on(&answer.text)
            };
            let before_an_app_stops_it = Some(SignedDuration::from_mins(25));
            assert_eq!(start("build"), (vec![1], before_an_app_stops_it));
            assert_eq!(start("lint"), (vec![1, 2], before_an_app_stops_it));
            assert_eq!(start("build"), (vec![1, 2], before_an_app_stops_it));
            let build = &os.starts()[0].name;
            os.set(build, os::Observed::Absent);
            assert_eq!(start("docs"), (vec![2, 3], before_an_app_stops_it));
        }
    }

    #[test]
    fn a_start_in_a_lanes_session_is_told_of_waits_and_of_no_command_for_the_background() {
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        let session = lane_session(Submitter::Session, vec![job()]);
        let mut server = serving(session, state.path(), &os);
        let conn = server.store.sql().unwrap();
        conn.execute(
            "INSERT INTO unit (title, state, attempt, holder, lease_until, created_at) VALUES ('a unit', 'claimed', 1, 'lane-1', 9000000000000, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0)",
            [],
        )
        .unwrap();
        let answer = server.start_job(json!({"name": "build"})).within_limit();
        assert_eq!(
            answer.text,
            "started the job build as job 1. It runs on its own, under its time limit. Call `job` with id 1 to see how it is going, or, when there is nothing else to do until it ends, submit waits with job 1: the session ends and the next one continues it with how the job ended."
        );
    }

    #[test]
    fn every_harness_tool_is_described_in_each_kind_of_session_that_offers_it() {
        let state = tempfile::tempdir().unwrap();
        let os = os::Scripted::new();
        let mut never_offered = HARNESS_TOOLS.to_vec();
        let mut served: Vec<(&str, String)> = Vec::new();
        for (kind, session) in [
            (
                "a lane's session with jobs",
                lane_session(Submitter::Session, vec![job()]),
            ),
            (
                "a lane's session with no jobs",
                lane_session(Submitter::Session, Vec::new()),
            ),
            ("a review", lane_session(Submitter::Review, Vec::new())),
            ("an owner's session", owner_session(false)),
            ("an owner's session that can take", owner_session(true)),
        ] {
            let server = serving(session, state.path(), &os);
            let listed = server.tool_list();
            let described = wf_tools(&OwnersSession {
                takes_units: kind == "an owner's session that can take",
                has_checks: true,
                has_jobs: true,
                proves_new_tests: true,
                hands_over: kind == "an owner's session that can take",
            });
            for tool in &described {
                let said = match kind {
                    "a lane's session with jobs" => tool.lanes_sessions,
                    "an owner's session" | "an owner's session that can take" => {
                        tool.owners_sessions
                    }
                    _ => continue,
                };
                assert_eq!(
                    said,
                    server.offers(tool.name),
                    "describe must give {} to {kind} exactly when it is offered there: correct wf_tools in describe.rs",
                    tool.name
                );
            }
            for name in HARNESS_TOOLS.iter().copied() {
                let tool = listed.iter().find(|tool| tool["name"] == name);
                assert_eq!(
                    tool.is_some(),
                    server.offers(name),
                    "{kind} must list {name} exactly when it answers it"
                );
                if let Some(tool) = tool {
                    never_offered.retain(|left| *left != name);
                    served.push((
                        name,
                        tool["description"].as_str().unwrap_or_default().to_owned(),
                    ));
                    assert!(
                        tool["description"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty()),
                        "{name} has no description in {kind}: say when to use it"
                    );
                }
            }
        }
        assert!(
            never_offered.is_empty(),
            "no session here offers {never_offered:?}: add the kind that does"
        );
        for tool in wf_tools(&OwnersSession {
            takes_units: true,
            has_checks: true,
            has_jobs: true,
            proves_new_tests: true,
            hands_over: true,
        }) {
            let opening = tool.says.trim_end_matches('.');
            assert!(
                served
                    .iter()
                    .any(|(name, says)| *name == tool.name && says.starts_with(opening)),
                "describe says of {} what no session is told: give wf_tools in describe.rs the first sentence of its description",
                tool.name
            );
        }
    }

    #[test]
    fn a_tool_for_work_is_offered_to_every_session_one_on_a_unit_is_but_a_review() {
        let anywhere = |_: &Checkout<'_>, _: &Value| Ok(String::new());
        let kinds = [
            ToolFn::OnUnit(nothing),
            ToolFn::OnWork(nothing),
            ToolFn::Anywhere(anywhere),
        ];
        for (session, offered) in [
            (lane_session(Submitter::Session, Vec::new()), [true; 3]),
            (
                lane_session(Submitter::Review, Vec::new()),
                [true, false, true],
            ),
            (owner_session(true), [true; 3]),
            (owner_session(false), [false, false, true]),
        ] {
            assert_eq!(kinds.map(|kind| kind.is_offered_to(&session)), offered);
        }
    }

    #[test]
    fn a_factory_with_no_jobs_and_no_text_of_its_own_gets_wfs_lines_alone() {
        let said = owner_instructions(&OwnerRules {
            factory: "plain",
            state_dir: Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            ground_rules: &[],
            takes: super::Takes::NoPrograms,
            other_code: None,
            hands_over: false,
        });
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                "This is the repo of the wfactory factory plain, in a session its owner started.",
                "Lanes may be working right now, each in a work tree of its own: leave those, the state directory /repo/.wf and the git refs under refs/wf/ alone.",
                "A heavy command run here takes memory and slots the lanes count on, and this factory names none to start as a job: ask the owner before one.",
                "Read GitHub issues, pull requests and failed job logs with `github_read`. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.",
                "Jobs fill memory, not cores: once a fan-out is past its settle time, idle cores with nothing waiting in `plain job room` mean wider or more jobs are yours to start, and a job refused or waiting while memory is available is a fault to fix then, not a status to report. `plain job start --wait 8h` waits for room itself: never write a loop around start.",
                "A slow command whose result depends only on its inputs, run again and again, belongs in the cache: the factory's code keeps it under a key wf hashes, and `plain cache --help` says how.",
                "The factory's own commands: run `plain --help`.",
            ]
        );
    }

    #[test]
    fn an_owners_session_reads_second_that_its_server_is_of_other_code() {
        let said = owner_instructions(&OwnerRules {
            factory: "plain",
            state_dir: Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            ground_rules: &[],
            takes: super::Takes::NoPrograms,
            other_code: Some(String::from("This server is of other code.")),
            hands_over: false,
        });
        assert_eq!(said.lines().nth(1), Some("This server is of other code."));
    }

    #[test]
    fn an_owners_session_hands_over_instead_of_merging_only_where_a_stack_lander_lands() {
        for hands_over in [true, false] {
            let said = owner_instructions(&OwnerRules {
                factory: "plain",
                state_dir: Path::new("/repo/.wf"),
                command: "plain",
                jobs: &[],
                checks: &[],
                ground_rules: &[],
                takes: super::Takes::NoPrograms,
                other_code: None,
                hands_over,
            });
            let told = said.contains("Never merge a pull request yourself")
                && said.contains("call hand_over");
            assert_eq!(told, hands_over, "{said}");
        }
    }

    #[test]
    fn a_start_with_some_variables_names_the_ones_missing() {
        assert_eq!(
            some_variables_missing(true, true, false),
            "mcp has WF_UNIT and WF_ATTEMPT set but not WF_EFFECT: a lane's session sets all three and an owner's session none, so this one lost some"
        );
        assert!(
            some_variables_missing(false, false, true)
                .starts_with("mcp has WF_EFFECT set but not WF_UNIT and WF_ATTEMPT")
        );
    }
}
