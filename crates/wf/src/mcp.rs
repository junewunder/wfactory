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

use self::ask_owner::ask_owner_tool;
use self::factory_tool::factory_tool_json;
use self::github_read::github_read_tool;
use self::hand_over::hand_over_tool;
use self::past_answers::past_answers_tool;
use self::read_inputs::{lanes_read_inputs_tool, taking_read_inputs_tool};
use self::run_check::{lanes_run_check_tool, owners_run_check_tool, taking_run_check_tool};
use self::start_job::{
    lanes_job_tool, lanes_start_job_tool, offers_jobs, owners_job_tool, owners_start_job_tool,
    taking_start_job_tool,
};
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
            tools.push(hand_over_tool());
        }
        tools.push(github_read_tool());
        tools
    }

    fn owner_tools(&self, owner: &OwnerSession) -> Vec<Value> {
        if owner.taking.is_some() {
            return self.taking_tools(owner);
        }
        let mut tools = vec![past_answers_tool()];
        if !owner.scope.may_run.is_empty() {
            tools.push(owners_run_check_tool(&owner.scope));
        }
        if !owner.scope.may_start.is_empty() {
            tools.push(owners_start_job_tool(&owner.scope, self.job_targets));
            tools.push(owners_job_tool());
        }
        tools
    }

    fn taking_tools(&self, owner: &OwnerSession) -> Vec<Value> {
        vec![
            take_tool(),
            owners_submit_tool(),
            taking_run_check_tool(&owner.scope),
            taking_read_inputs_tool(),
            past_answers_tool(),
            taking_start_job_tool(&owner.scope, self.job_targets),
            owners_job_tool(),
        ]
    }

    fn lane_tools(&self, scope: &SessionScope) -> Vec<Value> {
        let mut tools = vec![self.submit_tool(scope)];
        if !scope.ask.may_run.is_empty() {
            tools.push(lanes_run_check_tool(scope));
        }
        if !scope.ask.read_first.is_empty() {
            tools.push(lanes_read_inputs_tool(scope));
        }
        if scope.submitter == Submitter::Session {
            tools.push(past_answers_tool());
            tools.push(ask_owner_tool());
        }
        if offers_jobs(scope) {
            tools.push(lanes_start_job_tool(scope, self.job_targets));
            tools.push(lanes_job_tool());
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
