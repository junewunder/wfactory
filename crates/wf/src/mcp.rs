mod ask_owner;
mod calls;
mod conversation;
mod dev_server;
mod factory_tool;
mod failed_run;
mod github_read;
mod hand_over;
mod harness_tool;
mod instructions;
mod job_target;
mod moved;
mod past_answers;
mod read_inputs;
mod reviewer;
mod run_check;
mod served;
mod start_job;
mod submit;
mod told;
mod tool_lines;
mod tool_panics;
mod unguarded;
mod without_tools;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;
use lane::{CheckRunner, Clock, FilesCopies, Prepare, Submitter, Unanswered};
use os::Os;
use serde_json::{Value, json};
use store::Store;
use tracker::ServerWas;

use self::calls::{Calls, UntilTold};
use self::factory_tool::factory_tool_json;
use crate::hand::DefaultBranch;
use crate::new_tests::Proving;
use crate::tool_answer::{Answer, Sent};

pub use self::calls::ThisCall;
pub use self::conversation::CallNamingTheSession;
pub(crate) use self::factory_tool::tool_refused_beside;
pub use self::factory_tool::{
    Checkout, InParts, SessionTool, ToolFn, ToolScope, WithData, check_tools,
};
pub use self::failed_run::{Explainers, ExplainsFailures, FailedHere, FailedRun};
pub use self::harness_tool::{Beside, HarnessTool, Place};
pub(crate) use self::instructions::holds_line;
pub use self::instructions::{
    Fitted, OwnerRules, OwnerText, Takes, owner_text, some_variables_missing, unheard,
};
pub use self::job_target::{JobTarget, TakesATarget};
pub(crate) use self::job_target::{TargetOf, target_args};
use self::moved::newer_build_failed_answer;
pub use self::moved::{CallAfterTheMove, CallForTheNewerBuild, Ended, unanswered};
pub use self::past_answers::SearchesSessions;
pub use self::reviewer::ReviewerServer;
pub(crate) use self::run_check::names_to_offer;
pub(crate) use self::served::Followed;
pub use self::served::{NEEDS_A_UNIT, OwnerSession, Served, StartedHere, StartedJobs};
pub use self::tool_panics::ToolPanics;
pub use self::unguarded::{GuardsHere, HooksWrittenBy, how_a_person_adds_the_hook};
pub(crate) use self::without_tools::ToolsOffered;

pub const HARNESS_TOOLS: &[HarnessTool] = &[
    crate::owner_take::TOOL,
    submit::TOOL,
    run_check::TOOL,
    read_inputs::TOOL,
    past_answers::TOOL,
    ask_owner::TOOL,
    start_job::START_JOB,
    start_job::JOB,
    dev_server::TOOL,
    crate::new_tests::TOOL,
    crate::asked_review::TOOL,
    crate::review_findings::TOOL,
    crate::needed_checks::TOOL,
    crate::failed_before::TOOL,
    crate::verified::TOOL,
    crate::person_command::TOOL,
    hand_over::TOOL,
    github_read::TOOL,
];

pub fn harness_tools() -> impl Iterator<Item = &'static str> {
    HARNESS_TOOLS.iter().map(|tool| tool.name)
}

pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;

pub struct Server<'a> {
    pub gh: lane::Gh,
    pub default_branch: DefaultBranch,
    pub factory: &'a str,
    pub session: Served,
    pub state_dir: PathBuf,
    pub store: Store,
    pub os: &'a (dyn Os + Send + Sync),
    pub clock: &'a (dyn Clock + Sync),
    pub harness_tools: &'a [HarnessTool],
    pub tools: &'a [SessionTool],
    pub job_targets: &'a [TakesATarget],
    pub job_variables: &'a [crate::JobVariables],
    pub dev_servers: &'a [lane::DevServer],
    pub passed_env: BTreeMap<String, String>,
    pub memory_reserve: u64,
    pub slot_limits: std::collections::BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
    pub stop_timeout: Duration,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub max_attempts: u32,
    pub questions_take_defaults_after: Option<SignedDuration>,
    pub unanswered: Unanswered,
    pub prepare: Option<Prepare>,
    pub starting: lane::Starting,
    pub instructions_unheard: bool,
    pub reads_github: bool,
    pub copies: FilesCopies,
    pub moves: Option<crate::own_build::Moves>,
    pub proving: Proving,
    pub reviewing: Option<crate::asked_review::Reviewing<'a>>,
    pub panics: ToolPanics,
    pub guards: GuardsHere,
    pub explainers: Explainers,
    pub searches_sessions: Option<SearchesSessions>,
    pub room_waits: Option<crate::room_waits::RoomWaits>,
    pub this_call: Option<ThisCall>,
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
            Served::Owner(owner) => format!("session {} someone opened", owner.scope.server),
        }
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
            "tools/list" => Ok(self.offer_tools(&params)),
            "tools/call" => self.call(&params),
            other => Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!(
                    "no method {other}: this server answers initialize, ping, tools/list and tools/call"
                ),
            }),
        };
        if !self.is_to_be_answered() {
            return None;
        }
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => error_reply(id, error),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        json!({
            "protocolVersion": protocol_version(params),
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": self.factory, "version": env!("CARGO_PKG_VERSION") },
            "instructions": self.instructions().text,
        })
    }

    fn offer_tools(&self, params: &Value) -> Value {
        let tools = self.tool_list();
        let names: Value = tools.iter().map(|tool| tool["name"].clone()).collect();
        let tools = Value::from(tools);
        let tool_bytes = tools.to_string().len();
        let told = self.instructions();
        let instruction_bytes = told.text.len();
        let factory_tools_bytes = told.factory_tools_bytes;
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
                factory_tools_bytes,
                build,
                build_unread,
                "tools.offered"
            ),
            Served::Owner(owner) => tracing::info!(
                name: "tools.offered",
                owner_session = owner.scope.server,
                kind = Submitter::Session.kind(),
                tools = %names,
                checks = %json!(owner.scope.may_run.iter().map(|check| &check.run.name).collect::<Vec<_>>()),
                jobs = %json!(owner.scope.names_to_start()),
                tool_bytes,
                instruction_bytes,
                factory_tools_bytes,
                build,
                build_unread,
                "tools.offered"
            ),
        }
        let mut result = json!({ "tools": tools });
        self.answer_doctor(params, &mut result);
        result
    }

    fn tool_list(&self) -> Vec<Value> {
        let mut offered: Vec<(Place, Value)> = self
            .harness_tools
            .iter()
            .filter_map(|tool| Some(((tool.place)(&self.session), (tool.offer)(self)?)))
            .collect();
        offered.extend(
            self.factory_tools()
                .map(|tool| (Place::AmongTheFactorys, factory_tool_json(tool))),
        );
        offered.sort_by_key(|(place, _)| *place);
        offered.into_iter().map(|(_, tool)| tool).collect()
    }

    fn offers(&self, name: &str) -> bool {
        match self.harness_tools.iter().find(|tool| tool.name == name) {
            Some(tool) => (tool.offer)(self).is_some(),
            None => self.factory_tools().any(|tool| tool.name == name),
        }
    }

    fn call(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !self.offers(&name) {
            self.is_to_be_answered();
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
        let began = self.clock.awake();
        let another = self.another_conversation(params);
        let answer = another
            .as_ref()
            .and_then(|another| another.refusal_of(&name))
            .unwrap_or_else(|| {
                self.answer_of(&name, arguments, conversation::codex_thread_of(params))
            });
        let explained = answer
            .failed()
            .and_then(|failed| self.explained(params, failed));
        let answer = answer.ending_with(explained).within_limit();
        let cancelled = !self.is_to_be_answered();
        if !answer.refused && !cancelled && another.is_none() {
            self.note_a_wanted_call(&name);
        }
        let took_ms = (self.clock.awake() - began).as_millis() as i64;
        self.log_the_call(&name, &answer, took_ms, cancelled);
        let mut content = vec![json!({ "type": "text", "text": answer.text })];
        if !cancelled && std::mem::take(&mut self.instructions_unheard) {
            content.push(json!({ "type": "text", "text": unheard(&self.instructions().text) }));
        }
        if !cancelled
            && another.is_none()
            && let Some(notice) = self.unguarded_notice(params)
        {
            content.push(json!({ "type": "text", "text": notice }));
        }
        Ok(json!({ "content": content, "isError": answer.refused }))
    }

    fn log_the_call(&self, name: &str, answer: &Sent, took_ms: i64, cancelled: bool) {
        let why = answer.why_refused();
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
                took_ms,
                why,
                cancelled,
                "tool.called"
            ),
            Served::Owner(owner) => tracing::info!(
                name: "tool.called",
                owner_session = owner.scope.server,
                tool = name,
                refused = answer.refused,
                bytes = answer.text.len(),
                left_out_bytes = answer.left_out_bytes,
                took_ms,
                why,
                cancelled,
                "tool.called"
            ),
        }
    }

    pub(crate) fn lets_others_answer_during<T>(&self, rest: impl FnOnce() -> T) -> T {
        match &self.this_call {
            Some(call) => call.lets_others_work_during(rest),
            None => rest(),
        }
    }

    pub(crate) fn lets_calls_that_wait_begin(&self) {
        if let Some(call) = &self.this_call {
            call.lets_calls_that_wait_begin();
        }
    }

    fn is_to_be_answered(&self) -> bool {
        self.this_call.as_ref().is_none_or(ThisCall::ends)
    }

    pub(crate) fn runner(&mut self) -> CheckRunner<'_> {
        CheckRunner {
            inside_hold: None,
            store: &mut self.store,
            os: self.os,
            clock: self.clock,
            state_dir: &self.state_dir,
            passed_env: &self.passed_env,
            memory_reserve: self.memory_reserve,
            slot_limits: &self.slot_limits,
            machine_file: self.machine_file.as_deref(),
            stop_timeout: self.stop_timeout,
            poll: self.poll,
            room_poll: self.room_poll,
            prepare: self.prepare,
            max_attempts: self.max_attempts,
        }
    }
}

fn refusal(id: Value, why: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": why }], "isError": true },
    })
}

impl<'a> Server<'a> {
    pub fn serve(
        &mut self,
        mut input: impl Iterator<Item = std::io::Result<String>>,
        output: impl Write + Send,
    ) -> anyhow::Result<Ended> {
        self.serve_in_threads(&mut input, output, std::thread::Builder::new)
    }

    fn serve_in_threads(
        &mut self,
        input: &mut impl Iterator<Item = std::io::Result<String>>,
        output: impl Write + Send,
        thread: fn() -> std::thread::Builder,
    ) -> anyhow::Result<Ended> {
        let output = Mutex::new(output);
        let calls = Calls::default();
        let ended = std::thread::scope(|scope| {
            let ended = self.serve_beside((scope, thread), input, &output, &calls);
            if !matches!(ended, Ok(Ended::InputClosed)) {
                calls.all_answer_now();
            }
            ended
        });
        self.instructions_unheard |= calls.left_instructions_unheard();
        let ended = match ended? {
            Ended::StoreMoved(call) => Ended::StoreMoved(CallAfterTheMove {
                refusal: refusal(
                    call.refusal["id"].clone(),
                    &self.store_moved_answer(call.moved),
                ),
                ..call
            }),
            ended => ended,
        };
        match calls.not_sent() {
            Some(error) => Err(error.into()),
            None => Ok(ended),
        }
    }

    fn serve_beside<'scope, 'env, W: Write + Send>(
        &mut self,
        (scope, thread): (
            &'scope std::thread::Scope<'scope, 'env>,
            fn() -> std::thread::Builder,
        ),
        input: &mut impl Iterator<Item = std::io::Result<String>>,
        output: &'env Mutex<W>,
        calls: &Calls,
    ) -> anyhow::Result<Ended>
    where
        'a: 'scope,
    {
        for line in input {
            let line = line?;
            if let Some(error) = calls.not_sent() {
                return Err(error.into());
            }
            if line.trim().is_empty() {
                continue;
            }
            self.remember_what_started_after_a_wait();
            let message = match serde_json::from_str::<Value>(&line) {
                Ok(message) => message,
                Err(error) => {
                    let not_json = RpcError {
                        code: PARSE_ERROR,
                        message: format!("not JSON: {error}"),
                    };
                    send_in_turn(output, &error_reply(Value::Null, not_json))?;
                    continue;
                }
            };
            if let Some(id) = calls::cancels(&message) {
                calls.cancel(id);
                continue;
            }
            if !is_tool_call(&message) {
                if let Some(reply) = self.handle(&message) {
                    send_in_turn(output, &reply)?;
                }
                continue;
            }
            if let Ok(Some(moved)) = self.store.moved() {
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                return Ok(Ended::StoreMoved(CallAfterTheMove {
                    moved,
                    line,
                    refusal: refusal(id, ""),
                }));
            }
            if calls.none_goes_on()
                && let Some(placed) = self.newer_build()
            {
                return Ok(Ended::NewerBuild(CallForTheNewerBuild {
                    refusal: newer_build_failed_answer(&message, &placed),
                    placed,
                    line,
                }));
            }
            if let Some(codex_thread) = self.named_first_by(&message) {
                return Ok(Ended::SessionNamed(CallNamingTheSession {
                    codex_thread,
                    line,
                }));
            }
            self.opened_session_was(ServerWas::Called);
            self.begin_call((scope, thread()), message, output, calls)?;
        }
        Ok(Ended::InputClosed)
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a call goes on in a thread of its own and logs where its server logs"
    )]
    fn begin_call<'scope, 'env, W: Write + Send>(
        &mut self,
        (scope, thread): (
            &'scope std::thread::Scope<'scope, 'env>,
            std::thread::Builder,
        ),
        message: Value,
        output: &'env Mutex<W>,
        calls: &Calls,
    ) -> anyhow::Result<()>
    where
        'a: 'scope,
    {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let tool = message
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let store = match calls.idle_store() {
            Some(store) => store,
            None => {
                match crate::commands::open_store_reporting_moves(&self.state_dir, self.clock.now())
                {
                    Ok(store) => store,
                    Err(error) => {
                        let why = format!("Nothing was done: {error:#}. Make the same call again.");
                        return Ok(send_in_turn(output, &refusal(id, &why))?);
                    }
                }
            }
        };
        self.instructions_unheard |= calls.left_instructions_unheard();
        let offered = self.offers(&tool);
        let named = offered.then_some(tool.as_str());
        let this_call = calls.arrives(id.clone(), &self.session, (named, self.beside(&tool)));
        let leaves = this_call.leaves_when_dropped();
        let instructions_unheard = self.instructions_unheard;
        let server = self.for_a_call(store, this_call.clone());
        let calls = calls.clone();
        let (span, logs) = (
            tracing::Span::current(),
            tracing::dispatcher::get_default(Clone::clone),
        );
        let answers = move || {
            let _leaves = leaves;
            let clock = UntilTold {
                clock: server.clock,
                call: &this_call,
            };
            let mut server: Server<'_> = server;
            server.clock = &clock;
            let reply = match this_call.begins() {
                true => server.reply_to(&message),
                false => {
                    this_call.ends();
                    if offered {
                        let nothing = Answer::ok(String::new()).within_limit();
                        server.log_the_call(&tool, &nothing, 0, true);
                    }
                    None
                }
            };
            if let Some(reply) = reply
                && let Err(error) = send_in_turn(output, &reply)
            {
                calls.could_not_send(error);
            }
            calls.is_done_with(server.store, server.instructions_unheard);
        };
        let started = thread
            .name(String::from("answers-a-call"))
            .spawn_scoped(scope, move || {
                tracing::dispatcher::with_default(&logs, || span.in_scope(answers));
            });
        if let Err(error) = started {
            self.instructions_unheard = instructions_unheard;
            tracing::warn!(name: "mcp.call_not_begun", why = %error, "mcp.call_not_begun");
            let why = format!(
                "Nothing was done: the thread that answers this call cannot be started: {error}. Make the same call again."
            );
            send_in_turn(output, &refusal(id, &why))?;
        }
        Ok(())
    }

    fn reply_to(&mut self, call: &Value) -> Option<Value> {
        let reply = self.handle(call)?;
        let reply = self.or_moved_meanwhile(reply);
        Some(self.with_messages_told(call, reply))
    }

    fn beside(&self, tool: &str) -> Beside {
        self.harness_tools
            .iter()
            .find(|known| known.name == tool)
            .map_or(Beside::CallsThatWait, |known| known.beside)
    }

    fn for_a_call(&mut self, store: Store, this_call: ThisCall) -> Server<'a> {
        Server {
            gh: self.gh.clone(),
            default_branch: self.default_branch.clone(),
            factory: self.factory,
            session: self.session.clone(),
            state_dir: self.state_dir.clone(),
            store,
            os: self.os,
            clock: self.clock,
            harness_tools: self.harness_tools,
            tools: self.tools,
            job_targets: self.job_targets,
            job_variables: self.job_variables,
            dev_servers: self.dev_servers,
            passed_env: self.passed_env.clone(),
            memory_reserve: self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            machine_file: self.machine_file.clone(),
            stop_timeout: self.stop_timeout,
            poll: self.poll,
            room_poll: self.room_poll,
            max_attempts: self.max_attempts,
            questions_take_defaults_after: self.questions_take_defaults_after,
            unanswered: self.unanswered.clone(),
            prepare: self.prepare,
            starting: self.starting.clone(),
            instructions_unheard: std::mem::take(&mut self.instructions_unheard),
            reads_github: self.reads_github,
            copies: self.copies.clone(),
            moves: None,
            proving: self.proving.clone(),
            reviewing: self.reviewing.clone(),
            panics: self.panics.clone(),
            guards: self.guards.clone(),
            explainers: self.explainers.clone(),
            searches_sessions: self.searches_sessions,
            room_waits: self.room_waits.clone(),
            this_call: Some(this_call),
        }
    }
}

fn send_in_turn(output: &Mutex<impl Write>, message: &Value) -> std::io::Result<()> {
    let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
    send(&mut *output, message)
}

fn protocol_version(params: &Value) -> &str {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    asked
        .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
        .unwrap_or(PROTOCOL_VERSIONS[0])
}

fn error_reply(id: Value, error: RpcError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": error.code, "message": error.message },
    })
}

#[cfg(test)]
pub(crate) mod for_tests;
#[cfg(test)]
mod made_up;

#[cfg(test)]
mod tests {
    use lane::Submitter;

    use super::for_tests::{job, lane_session, owner_session, serving};
    use super::{HARNESS_TOOLS, harness_tools};
    use crate::describe::{OwnersSession, wf_tools};

    #[test]
    fn a_session_off_github_is_neither_told_of_github_read_nor_offered_it() {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        for reads_github in [true, false] {
            let mut server = serving(
                lane_session(Submitter::Session, Vec::new()),
                state.path(),
                &os,
            );
            server.reads_github = reads_github;
            assert_eq!(server.offers(lane::GITHUB_READ_TOOL), reads_github);
            let told = server.instructions().text;
            assert_eq!(
                told.contains(lane::GITHUB_READ_TOOL),
                reads_github,
                "{told}"
            );
        }
    }

    #[test]
    fn every_harness_tool_is_described_in_each_kind_of_session_that_offers_it() {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut never_offered: Vec<&str> = harness_tools().collect();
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
            ("a session someone opened", owner_session(false)),
            ("a session someone opened with take", owner_session(true)),
        ] {
            let server = serving(session, state.path(), &os);
            let listed = server.tool_list();
            let described = wf_tools(&OwnersSession {
                takes_units: kind == "a session someone opened with take",
                has_checks: true,
                has_whole_checks: true,
                has_checks_by_eye: false,
                has_jobs: true,
                has_dev_servers: true,
                reads_github: true,
                proves_new_tests: true,
                offers_reviews: true,
                hands_over: kind == "a session someone opened with take",
            });
            for tool in &described {
                let said = match kind {
                    "a lane's session with jobs" => tool.lanes_sessions,
                    "a session someone opened" | "a session someone opened with take" => {
                        tool.owners_sessions
                    }
                    _ => continue,
                };
                assert_eq!(
                    said,
                    server.offers(tool.name),
                    "describe must give {} to {kind} exactly when it is offered there: correct its HarnessTool",
                    tool.name
                );
            }
            for name in harness_tools() {
                let tool = listed.iter().find(|tool| tool["name"] == name);
                assert_eq!(
                    tool.is_some(),
                    server.offers(name),
                    "{kind} must list {name} exactly when it answers it"
                );
                if let Some(tool) = tool {
                    let waits = HARNESS_TOOLS
                        .iter()
                        .any(|known| known.name == name && known.waits);
                    assert!(
                        waits || tool["inputSchema"]["properties"]["wait_seconds"].is_null(),
                        "{name} takes wait_seconds, so report served-tools would call it slow: set waits in its HarnessTool"
                    );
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
            has_whole_checks: true,
            has_checks_by_eye: false,
            has_jobs: true,
            has_dev_servers: true,
            reads_github: true,
            proves_new_tests: true,
            offers_reviews: true,
            hands_over: true,
        }) {
            let opening = tool.says.trim_end_matches('.');
            assert!(
                served
                    .iter()
                    .any(|(name, says)| *name == tool.name && says.starts_with(opening)),
                "describe says of {} what no session is told: give its HarnessTool the first sentence of its description",
                tool.name
            );
        }
    }
}
