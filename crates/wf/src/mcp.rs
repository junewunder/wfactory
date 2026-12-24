mod ask_owner;
mod factory_tool;
mod github_read;
mod hand_over;
mod instructions;
mod job_target;
mod moved;
mod past_answers;
mod read_inputs;
mod run_check;
mod served;
mod start_job;
mod submit;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;
use lane::{
    ASK_OWNER_TOOL, CheckRunner, Clock, FilesCopies, GITHUB_READ_TOOL, HAND_OVER_TOOL, JOB_TOOL,
    NEEDED_CHECKS_TOOL, NEW_TESTS_TOOL, PAST_ANSWERS_TOOL, Prepare, READ_INPUTS_TOOL,
    RUN_CHECK_TOOL, START_JOB_TOOL, SUBMIT_TOOL, SessionScope, Submitter, TAKE_TOOL, Unanswered,
    VERIFIED_TOOL,
};
use os::Os;
use serde_json::{Value, json};
use store::Store;
use tracker::ServerWas;

use self::factory_tool::factory_tool_json;
use self::past_answers::past_answers_tool;
use self::run_check::{owner_checks_words, run_check_tool, unit_checks_words};
use self::start_job::{job_tool, listed_runs, named_job_tool, offers_jobs, start_job_tool};
use crate::new_tests::Proving;
use crate::owner_take::{owners_submit_tool, take_tool};

pub use self::factory_tool::{Checkout, SessionTool, ToolFn, ToolScope, check_tools};
pub use self::instructions::{
    OwnerRules, Takes, holds_line, owner_instructions, some_variables_missing, unheard,
};
pub use self::job_target::JobTarget;
pub(crate) use self::job_target::{TargetOf, target_args};
pub use self::moved::{CallAfterTheMove, Ended};
pub use self::served::{NEEDS_A_UNIT, OwnerSession, Served, StartedHere};

pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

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

pub fn send(output: &mut impl Write, message: &Value) -> std::io::Result<()> {
    writeln!(output, "{message}")?;
    output.flush()
}

pub fn tools_changed() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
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
}

fn error_reply(id: Value, error: RpcError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": error.code, "message": error.message },
    })
}

#[cfg(test)]
mod for_tests;

#[cfg(test)]
mod tests {
    use lane::{HARNESS_TOOLS, Submitter};

    use super::for_tests::{job, lane_session, owner_session, serving};
    use crate::describe::{OwnersSession, wf_tools};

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
}
