use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use rusqlite::params;
use secrets::Secrets;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::call_refused::CallRefused;
use crate::check::RunCheck;
use crate::claude::{BASH_COMMAND_CHARS, PermissionMode, SHELL_TOOL, TOOL_INPUT_CHARS};
use crate::command::Run;
use crate::env_files::secrets_near;
use crate::findings::Finding;
use crate::gather::{Gathered, read_first_section};
use crate::latest_call::LatestCall;
use crate::missing_program::{self, NamedWorker};
use crate::session_entries::{CANNOT_READ_ITS_SESSIONS, SessionEntry};
use crate::session_time::whole_session_limit;
use crate::start::Started;
use crate::submit::Submitted;
use crate::tools::{
    ASK_OWNER_TOOL, JOB_TOOL, PAST_ANSWERS_TOOL, READ_INPUTS_TOOL, RUN_CHECK_TOOL, START_JOB_TOOL,
    SUBMIT_TOOL, served_name,
};
use crate::tree_at_start::TreeAtStart;
use crate::usage::{
    RateLimits, SessionRan, Unserved, take_last_reading, take_limit_hit, take_outage, take_served,
    take_sign_in_refused,
};
use crate::wait::{Launch, StartsSession, Waited, Watch, WhoseTurn, ended_in_words};
use crate::work::SessionJobTag;
use crate::workspace::Workspace;
use crate::{Cx, Error, NamedWorkers, Stop};
use jobs::JobId;
use tracker::{
    BeforeAttempt, Cause, DEFAULT_WORKER, Effort, EndedAttempt, FollowsSettings, ModelAndEffort,
    QuestionId, SessionSettings, Setting, SettingValue, StartedAt, Stated, Tried,
};

const SESSION_NEVER_STARTED: &str = "the service manager did not start the job of its session in time, or gave no answer when asked to";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub prompt: String,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    pub may_run: Vec<RunCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_start: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_prove: Vec<Run>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_first: Vec<Gathered>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<SessionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_after: Option<SignedDuration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks_once_for: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

impl WorkerChoice {
    pub fn named(name: &str) -> Self {
        Self {
            name: Some(name.to_owned()),
            ..Self::default()
        }
    }

    pub fn model(model: &str) -> WorkerChoice {
        WorkerChoice {
            model: Some(model.to_owned()),
            ..Self::default()
        }
    }

    pub fn effort(self, effort: Effort) -> WorkerChoice {
        WorkerChoice {
            effort: Some(effort),
            ..self
        }
    }

    pub fn read_only(self) -> WorkerChoice {
        WorkerChoice {
            permission_mode: Some(PermissionMode::ReadOnly),
            ..self
        }
    }

    pub(crate) fn given_to(self, worker: &str) -> WorkerChoice {
        if worker == DEFAULT_WORKER {
            return self;
        }
        WorkerChoice {
            name: Some(worker.to_owned()),
            model: None,
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRef {
    pub(crate) id: Box<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<Box<Conversation>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Conversation {
    name: Option<String>,
    provider: String,
    native: Option<String>,
    workspace: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    given_by_a_setting: bool,
}

pub const APPS_OWN_ID_IN_A_RESULT: &str = "$.owner.native";
pub(crate) const OWNERS_SESSION: &str = "the owner's session";

impl Conversation {
    pub(crate) fn of_an_owners_session(workspace: &Path) -> Conversation {
        Conversation {
            name: None,
            provider: String::from(OWNERS_SESSION),
            native: None,
            workspace: workspace.to_owned(),
            given_by_a_setting: false,
        }
    }
}

impl SessionRef {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn worker_a_setting_gave_it_to(&self) -> Option<&str> {
        self.owner
            .as_ref()
            .filter(|owner| owner.given_by_a_setting)?
            .name
            .as_deref()
    }

    fn worker_the_program_named(&self) -> Option<&str> {
        self.owner
            .as_ref()
            .filter(|owner| !owner.given_by_a_setting)?
            .name
            .as_deref()
    }

    pub(crate) fn of(id: String) -> SessionRef {
        SessionRef {
            id: id.into(),
            owner: None,
        }
    }
}

impl Ask {
    pub(crate) fn choice(&self) -> WorkerChoice {
        let mut choice = self.worker.clone().unwrap_or_default();
        if choice.name.is_none() {
            choice.name = self
                .continues
                .as_ref()
                .and_then(SessionRef::worker_the_program_named)
                .map(str::to_owned);
        }
        choice
    }

    pub fn silence_limit(&self) -> SignedDuration {
        self.silent_after.unwrap_or(DEFAULT_SILENT_AFTER)
    }
}

pub const SESSION_STEP: &str = "session";
pub const DEFAULT_SILENT_AFTER: SignedDuration = SignedDuration::from_mins(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    commit: String,
}

impl Candidate {
    pub fn commit(&self) -> &str {
        &self.commit
    }

    pub(crate) fn of(commit: String) -> Candidate {
        Candidate { commit }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Done {
        candidate: Candidate,
        report: String,
        session: SessionRef,
    },
    Cant {
        why: String,
        session: SessionRef,
    },
    Needs {
        question: String,
        asked: Vec<QuestionId>,
        session: SessionRef,
    },
    HandsBack {
        why: String,
        session: SessionRef,
    },
    Waits {
        job: Started,
        report: String,
        session: SessionRef,
    },
    Silent,
    Lost {
        how: String,
    },
}

impl Said {
    pub fn name(&self) -> &'static str {
        match self {
            Said::Done { .. } => "done",
            Said::Cant { .. } => "cant",
            Said::Needs { .. } => "needs",
            Said::HandsBack { .. } => "hands_back",
            Said::Waits { .. } => "waits",
            Said::Silent => "silent",
            Said::Lost { .. } => "lost",
        }
    }

    pub fn session(&self) -> Option<&SessionRef> {
        match self {
            Said::Done { session, .. }
            | Said::Cant { session, .. }
            | Said::Needs { session, .. }
            | Said::HandsBack { session, .. }
            | Said::Waits { session, .. } => Some(session),
            Said::Silent | Said::Lost { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "said", rename_all = "snake_case")]
pub(crate) enum SaidRecord {
    Done {
        commit: String,
        report: String,
    },
    Cant {
        why: String,
    },
    Needs {
        question: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        asked: Vec<QuestionId>,
    },
    HandsBack {
        why: String,
    },
    Waits {
        report: String,
        started: Started,
    },
    Silent,
    Lost {
        how: String,
    },
}

impl SaidRecord {
    fn said(self, session: SessionRef) -> Said {
        match self {
            SaidRecord::Done { commit, report } => Said::Done {
                candidate: Candidate::of(commit),
                report,
                session,
            },
            SaidRecord::Cant { why } => Said::Cant { why, session },
            SaidRecord::Needs { question, asked } => Said::Needs {
                question,
                asked,
                session,
            },
            SaidRecord::HandsBack { why } => Said::HandsBack { why, session },
            SaidRecord::Waits { report, started } => Said::Waits {
                job: started,
                report,
                session,
            },
            SaidRecord::Silent => Said::Silent,
            SaidRecord::Lost { how } => Said::Lost { how },
        }
    }
}

impl SaidRecord {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            SaidRecord::Done { .. } => "done",
            SaidRecord::Cant { .. } => "cant",
            SaidRecord::Needs { .. } => "needs",
            SaidRecord::HandsBack { .. } => "hands_back",
            SaidRecord::Waits { .. } => "waits",
            SaidRecord::Silent => "silent",
            SaidRecord::Lost { .. } => "lost",
        }
    }

    fn text(&self) -> &str {
        match self {
            SaidRecord::Done { report: text, .. }
            | SaidRecord::Cant { why: text }
            | SaidRecord::Needs { question: text, .. }
            | SaidRecord::HandsBack { why: text }
            | SaidRecord::Waits { report: text, .. }
            | SaidRecord::Lost { how: text } => text,
            SaidRecord::Silent => "",
        }
    }

    fn reported(&self) -> &str {
        match self {
            SaidRecord::Lost { .. } => "",
            submitted => submitted.text(),
        }
    }

    fn ended_in_words(&self) -> String {
        match self.text() {
            "" => String::from(self.name()),
            text => format!("{}: {text}", self.name()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Selected<T> {
    #[serde(flatten)]
    pub input: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

impl<T> Selected<T> {
    pub fn new(input: T, worker: &dyn Worker) -> Self {
        Self {
            input,
            provider: (worker.provider() != "claude").then(|| worker.provider().to_owned()),
        }
    }
}

fn as_set(choice: &WorkerChoice, settings: &SessionSettings) -> WorkerChoice {
    WorkerChoice {
        model: settings
            .model()
            .map(str::to_owned)
            .or_else(|| choice.model.clone()),
        effort: settings.effort().or(choice.effort),
        ..choice.clone()
    }
}

fn stated(worker: &dyn Worker, choice: &WorkerChoice, set: &SessionSettings) -> ModelAndEffort {
    let asked = as_set(choice, set);
    ModelAndEffort {
        model: Stated::of(
            worker.asked_model(&asked),
            set.model_setting(),
            choice.model.as_deref(),
        ),
        effort: Stated::of(
            worker.asked_effort(&asked).map(Effort::name),
            set.effort_setting(),
            choice.effort.map(Effort::name),
        ),
    }
}

fn follows_a_set_model(worker: &dyn Worker) -> bool {
    const ANY: &str = "any-model";
    worker.pinned_model().is_none() && worker.asked_model(&WorkerChoice::model(ANY)) == Some(ANY)
}

fn follows_a_set_effort(worker: &dyn Worker) -> bool {
    Effort::ALL
        .into_iter()
        .all(|effort| worker.asked_effort(&WorkerChoice::default().effort(effort)) == Some(effort))
}

#[derive(Clone)]
pub(crate) enum PickedBy {
    Program,
    ConversationHeld,
    Settings(Option<Box<Setting>>),
}

impl PickedBy {
    pub(crate) fn of(choice: &WorkerChoice) -> PickedBy {
        match choice.name {
            Some(_) => PickedBy::Program,
            None => PickedBy::Settings(None),
        }
    }

    pub(crate) fn who_held(session: &SessionRef, choice: &WorkerChoice) -> PickedBy {
        match (&choice.name, session.worker_a_setting_gave_it_to()) {
            (Some(_), None) => PickedBy::Program,
            _ => PickedBy::ConversationHeld,
        }
    }

    fn setting(&self) -> Option<&Setting> {
        match self {
            PickedBy::Program | PickedBy::ConversationHeld => None,
            PickedBy::Settings(setting) => setting.as_deref(),
        }
    }
}

fn named_in(setting: Option<&Setting>) -> &str {
    match setting.map(|setting| &setting.value) {
        Some(SettingValue::UseWorker(worker)) => worker,
        _ => DEFAULT_WORKER,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Workers<'a> {
    default: &'a dyn Worker,
    named: &'a NamedWorkers,
}

impl<'a> Workers<'a> {
    fn named(self, name: &str) -> Result<&'a dyn Worker, Error> {
        self.named.get(name).map(|w| &**w as &dyn Worker).ok_or_else(|| {
            let names = self.named.keys().collect::<Vec<_>>();
            Error::Worker(format!("unknown worker {name:?}, register it with named_worker, omit the name for the default, or choose from {names:?}"))
        })
    }

    fn resolve(self, choice: &WorkerChoice) -> Result<&'a dyn Worker, Error> {
        match &choice.name {
            Some(name) => self.named(name),
            None => Ok(self.default),
        }
    }

    fn has(self, name: &str) -> bool {
        name == DEFAULT_WORKER || self.named.contains_key(name)
    }

    fn names(self) -> Vec<String> {
        std::iter::once(DEFAULT_WORKER)
            .chain(self.named.keys().map(String::as_str))
            .map(str::to_owned)
            .collect()
    }
}

struct Starting<'a> {
    ask: WorkerAsk<'a>,
    start: SessionStart,
    env: SessionEnv,
    prompt: String,
    program: String,
}

#[derive(Clone)]
pub(crate) struct WorkerAsk<'a> {
    pub worker: &'a dyn Worker,
    pub picked_by: PickedBy,
    pub prompt: &'a dyn Fn(bool) -> String,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    pub memory_needed: Option<u64>,
    pub slots: &'a [String],
    pub may_run: &'a [RunCheck],
    pub may_start: &'a [Run],
    pub silent_after: SignedDuration,
    pub choice: WorkerChoice,
    pub continues: Option<&'a SessionRef>,
    pub attempt_goes_on_unserved: bool,
}

pub(crate) struct Worked {
    commits: crate::Commits,
    pub transcript: Transcript,
    pub waited: Waited,
    pub submitted: Option<Submission>,
    pub session: SessionRef,
    pub unserved: Option<Unserved>,
}

impl<'a> WorkerAsk<'a> {
    fn given_by(
        &self,
        setting: Option<Setting>,
        workers: Workers<'a>,
    ) -> Result<WorkerAsk<'a>, Error> {
        let Some(setting) = setting else {
            return Ok(self.clone());
        };
        let choice = self.choice.clone().given_to(named_in(Some(&setting)));
        Ok(WorkerAsk {
            worker: match &choice.name {
                Some(name) => workers.named(name)?,
                None => self.worker,
            },
            choice,
            picked_by: PickedBy::Settings(Some(Box::new(setting))),
            ..self.clone()
        })
    }

    fn was_given_by_a_setting(&self) -> bool {
        let Some(name) = self.choice.name.as_deref() else {
            return false;
        };
        self.picked_by.setting().is_some()
            || self
                .continues
                .and_then(SessionRef::worker_a_setting_gave_it_to)
                == Some(name)
    }
}

impl Worked {
    fn served_since(&self, ended_at: jiff::Timestamp) -> Option<jiff::Timestamp> {
        if self.ended_well() {
            Some(ended_at)
        } else {
            self.used_a_tool().then_some(self.waited.job.launched_at)
        }
    }

    pub(crate) fn used_a_tool(&self) -> bool {
        self.submitted.is_some() || !self.transcript.tools.is_empty()
    }

    pub fn ended_well(&self) -> bool {
        !self.waited.timed_out()
            && self
                .waited
                .job
                .ending
                .as_ref()
                .is_some_and(jobs::Ending::succeeded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Submission {
    pub outcome: Submitted,
    pub report: String,
    pub job: Option<JobId>,
    pub findings: Vec<Finding>,
}

impl Submission {
    fn parts(self) -> (Submitted, String, Option<JobId>) {
        (self.outcome, self.report, self.job)
    }
}

pub fn fresh_session_id(sessions_from: uuid::Uuid, effect: i64) -> String {
    let effect = u128::from(effect.unsigned_abs() & 0x0000_ffff_ffff_ffff);
    uuid::Uuid::from_u128(sessions_from.as_u128() ^ effect)
        .hyphenated()
        .to_string()
}

pub fn left_work_message(commit_title: &str, attempt: u32, how_it_ended: &str) -> String {
    format!("{commit_title}\n\nWork left by attempt {attempt}, {how_it_ended}.")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionRecord {
    #[serde(flatten)]
    pub(crate) said: SaidRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) job: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kept: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thread: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<Box<Conversation>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) lost_tools: bool,
}

impl SessionRecord {
    pub(crate) fn conversation(&self) -> SessionRef {
        SessionRef {
            id: self.session.clone().unwrap_or_default().into(),
            owner: self.owner.clone(),
        }
    }

    pub(crate) fn work(&self) -> Option<&str> {
        match &self.said {
            SaidRecord::Done { commit, .. } => Some(commit),
            _ => self.kept.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviousAttempt {
    pub attempt: u32,
    pub said: &'static str,
    pub text: String,
    pub kept: Option<String>,
    pub ended: Vec<EndedAttempt>,
    pub owner_said: Vec<Tried>,
}

impl PreviousAttempt {
    fn of(attempt: u32, record: SessionRecord, before: BeforeAttempt) -> PreviousAttempt {
        let kept = record.work().map(String::from);
        PreviousAttempt {
            attempt,
            said: record.said.name(),
            text: record.said.text().to_owned(),
            kept,
            ended: before.ended,
            owner_said: before.owner_said,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnv {
    pub submit_command: Vec<String>,
    pub may_run: Vec<RunCheck>,
    pub workspace: PathBuf,
    pub tools_command: Option<Vec<String>>,
    pub choice: WorkerChoice,
    pub session: SessionStart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStart {
    Fresh { id: String },
    Continues { id: String },
}

impl SessionStart {
    pub fn id(&self) -> &str {
        match self {
            SessionStart::Fresh { id } | SessionStart::Continues { id } => id,
        }
    }

    pub(crate) fn session_id<'a>(&'a self, continues: Option<&'a SessionRef>) -> &'a str {
        match (self, continues) {
            (SessionStart::Continues { .. }, Some(earlier)) => earlier.id(),
            _ => self.id(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub input: String,
    pub refusals: BTreeSet<CallRefused>,
}

impl ToolCall {
    pub fn input_hiding(&self, secrets: &Secrets) -> String {
        match serde_json::from_str::<Value>(&self.input) {
            Ok(mut input) if self.name != SHELL_TOOL => {
                let whole = input.clone();
                secrets.hide_in(&mut input);
                if input == whole {
                    self.input.clone()
                } else {
                    input.to_string()
                }
            }
            _ => secrets.hide(&self.input),
        }
    }

    pub(crate) fn input_to_keep(&self, secrets: &Secrets) -> String {
        self.cut_to_its_limit(&self.input_hiding(secrets))
    }

    pub fn input_shown(&self) -> String {
        self.cut_to_its_limit(&self.input)
    }

    fn cut_to_its_limit(&self, input: &str) -> String {
        let limit = if self.name == SHELL_TOOL {
            BASH_COMMAND_CHARS
        } else {
            TOOL_INPUT_CHARS
        };
        input.chars().take(limit).collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    pub native_id: Option<String>,
    pub reported_model: Option<String>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub tokens_are_partial: bool,
    pub failure: Option<String>,
    pub provider: String,
    pub worker: Option<String>,
    pub cost_micro_usd: Option<u64>,
    pub turns: Option<u32>,
    pub duration_ms: Option<u64>,
    pub tools: Vec<ToolCall>,
    pub rate_limits: RateLimits,
    pub limit_ended: Option<String>,
    pub outage_ended: Option<String>,
    pub sign_in_refused: Option<String>,
    pub lost_tools: bool,
}

impl Transcript {
    pub(crate) fn unserved(&self) -> Option<Unserved> {
        let sign_in = self.sign_in_refused.clone().map(Unserved::SignIn);
        sign_in
            .or_else(|| self.limit_ended.clone().map(Unserved::Limit))
            .or_else(|| self.outage_ended.clone().map(Unserved::Outage))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SessionEnded<'a> {
    pub unit: tracker::UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub job: jobs::JobId,
    pub workspace: &'a Path,
    pub submit_command: &'a [String],
    pub said: &'a Said,
    pub transcript: &'a Transcript,
}

pub(crate) fn tools_ran_in<'a>(tools: &[ToolCall], workspace: &'a Path) -> Option<&'a Path> {
    (!tools.is_empty()).then_some(workspace)
}

pub fn log_session_ended(ended: &SessionEnded<'_>) {
    let transcript = ended.transcript;
    tracing::info!(
        name: "session.ended",
        provider = transcript.provider,
        worker = transcript.worker.as_deref().unwrap_or("default"),
        reported_model = transcript.reported_model,
        unit = ended.unit.0,
        attempt = ended.attempt,
        effect = ended.effect,
        said = ended.said.name(),
        session = ended.said.session().map(SessionRef::id),
        job = ended.job.0,
        workspace = %ended.workspace.display(),
        submit = shell_join(ended.submit_command),
        cost_micro_usd = transcript.cost_micro_usd,
        input_tokens = transcript.input_tokens,
        cached_input_tokens = transcript.cached_input_tokens,
        output_tokens = transcript.output_tokens,
        tokens_are_partial = transcript.tokens_are_partial.then_some(true),
        turns = transcript.turns,
        duration_ms = transcript.duration_ms,
        tool_calls = transcript.tools.len(),
        "session.ended"
    );
    let secrets = secrets_near(tools_ran_in(&transcript.tools, ended.workspace));
    for (n, tool) in transcript.tools.iter().enumerate() {
        tracing::debug!(
            name: "session.tool",
            unit = ended.unit.0,
            attempt = ended.attempt,
            job = ended.job.0,
            n,
            tool = tool.name,
            input = tool.input_to_keep(&secrets),
            refused = CallRefused::to_log(&tool.refusals),
            "session.tool"
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderLink {
    Reconnecting(String),
    Working,
}

pub trait Worker {
    fn accepts_legacy_step(&self, command: Option<&[String]>, finished: bool) -> bool {
        finished && !command.is_some_and(crate::claude::legacy_claude_command)
    }
    fn assigns_native_id(&self) -> bool {
        false
    }

    fn validate(&self, _env: &SessionEnv) -> Result<(), String> {
        Ok(())
    }
    fn plan(&self) -> Option<crate::Plan> {
        None
    }
    fn program(&self) -> Option<&str> {
        None
    }
    fn sign_in(
        &self,
        _dir: &Path,
        _lanes_env: &BTreeMap<String, String>,
    ) -> Option<crate::WorkerSignIn> {
        None
    }
    fn why_its_program_is_unfit(
        &self,
        _dir: &Path,
        _lanes_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        None
    }
    fn provider(&self) -> &str {
        std::any::type_name::<Self>()
    }
    fn asked_model<'a>(&'a self, _choice: &'a WorkerChoice) -> Option<&'a str> {
        None
    }
    fn pinned_model(&self) -> Option<&str> {
        None
    }
    fn asked_effort(&self, _choice: &WorkerChoice) -> Option<Effort> {
        None
    }
    fn asked_permission_mode(&self, _choice: &WorkerChoice) -> Option<PermissionMode> {
        None
    }
    fn leaves_permission_mode_to_wf(&self) -> bool {
        false
    }
    fn sets_without_showing(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String>;
    fn command_with_env(
        &self,
        prompt: &str,
        env: &SessionEnv,
        _passed_env: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        self.command(prompt, env)
    }
    fn read(&self, output: &Path) -> Transcript;
    fn entries_on(&self, _line: &str) -> Result<Vec<SessionEntry>, String> {
        Err(String::from(CANNOT_READ_ITS_SESSIONS))
    }
    fn hear(&self, _line: &str, _open_calls: &mut BTreeSet<String>) {}
    fn latest_call(&self, _output: &Path) -> Option<LatestCall> {
        None
    }
    fn provider_link(&self, _line: &str) -> Option<ProviderLink> {
        None
    }
    fn rate_limits(&self, _line: &str) -> RateLimits {
        RateLimits::default()
    }
    fn follows_tool_calls(&self) -> bool {
        false
    }
    fn speaks_mcp(&self) -> bool {
        false
    }
    fn can_continue(&self, _id: &str, _workspace: &Path) -> Result<(), String> {
        Err(String::from("this worker cannot continue a session"))
    }
}

pub const FOOTER: &str = "

---
Avoid running `gh` in the shell. It bypasses the wait every factory shares when GitHub limits calls.
When you are finished, end the session by running exactly one of these commands, then stop:
- `{submit} --outcome done --report \"<what you did>\"` when the work is done.
- `{submit} --outcome cant --report \"<why it cannot be done>\"` if it cannot be done.
- `{submit} --outcome needs --report \"<the question>\"` if the operator must decide something first.
- `{submit} --outcome hands-back --report \"<why>\"` if it should be tried again later.
Submitting ends the session: once you have submitted, do nothing more and stop. A session still running after it submitted is stopped. A submit whose answer says that it is not recorded does not count: do what the answer says, then submit again.
Only make an intermediate commit if the factory asks for one. Leave the final commit to the harness.";

pub const TOOLS_FOOTER: &str = "

---
When you are finished, end the session by calling the `submit` tool ({submit_tool}) once, then stop. Its `outcome` is one of:
- `done` when the work is done; `report` says what you did.
- `cant` if it cannot be done; `report` says why.
- `needs` if the operator must decide something first; `report` is the question.
- `hands_back` if it should be tried again later; `report` says why.
{waits}Submitting ends the session: once you have submitted, do nothing more and stop. A session still running after it submitted is stopped. A submit whose answer says that it is not recorded does not count: do what the answer says, then submit again.
{ask}{checks}{jobs}{inputs}Only make an intermediate commit if the factory asks for one. Leave the final commit to the harness.";

pub fn shell_join(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '+' | ',' | '@')
                });
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn ask_line() -> String {
    format!(
        "If the operator must decide something, look first with `past_answers` ({}) for an answer already given, then ask with `ask_owner` ({}), finish what does not depend on the answer, and submit `needs`: the work tree is kept for when the answer comes.\n",
        served_name(PAST_ANSWERS_TOOL),
        served_name(ASK_OWNER_TOOL)
    )
}

pub fn prompt_with_tools_footer(prompt: &str, ask: &Ask) -> String {
    let checks = if ask.may_run.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = ask
            .may_run
            .iter()
            .map(|check| format!("`{}`", check.name))
            .collect();
        format!(
            "Before you submit, run the checks with the `run_check` tool ({}): it runs the exact command the harness checks the work with, as a job of its own under its time limit. A check may take long: `run_check` waits a while and may answer that the check is still running, and then you call `run_check` again with the same check to keep waiting for that same run. Do not run a check in the background in Bash or poll it with sleep. Checks: {}.\n",
            served_name(RUN_CHECK_TOOL),
            names.join(", ")
        )
    };
    let (waits, jobs) = if ask.may_start.is_empty() {
        (String::new(), String::new())
    } else {
        let names: Vec<String> = ask
            .may_start
            .iter()
            .map(|run| format!("`{}` (limit {:#})", run.name, run.time_limit))
            .collect();
        (
            String::from(
                "- `waits` with `job`, the id of a job you started, when there is nothing left to do until it ends; `report` says what you will do with its result. The work tree is kept, and the session is continued with how the job ended and where its output is.\n",
            ),
            format!(
                "A long job, such as a build or a sweep, is started with the `start_job` tool ({}), which answers with its id once the job has started; it runs under its own time limit and keeps running when this session ends only if you submit `waits` on it. The `job` tool ({}) waits a while for one and says how it ended or that it is still running. Never wait on a job by polling it with sleep in Bash: submit `waits` instead. Jobs: {}.\n",
                served_name(START_JOB_TOOL),
                served_name(JOB_TOOL),
                names.join(", ")
            ),
        )
    };
    let inputs = if ask.read_first.is_empty() {
        String::new()
    } else {
        format!(
            "The `read_inputs` tool ({}) returns every gathered input in one call.\n",
            served_name(READ_INPUTS_TOOL)
        )
    };
    format!(
        "{prompt}{}",
        TOOLS_FOOTER
            .replace("{submit_tool}", &served_name(SUBMIT_TOOL))
            .replace("{ask}", &ask_line())
            .replace("{checks}", &checks)
            .replace("{waits}", &waits)
            .replace("{jobs}", &jobs)
            .replace("{inputs}", &inputs)
    )
}

pub fn prompt_with_footer(prompt: &str, submit_command: &[String]) -> String {
    format!(
        "{prompt}{}",
        FOOTER.replace("{submit}", &shell_join(submit_command))
    )
}

pub const WF_STATE_DIR: &str = "WF_STATE_DIR";
pub const WF_UNIT: &str = "WF_UNIT";
pub const WF_ATTEMPT: &str = "WF_ATTEMPT";
pub const WF_BASE_OF: &str = "WF_BASE_OF";
pub const WF_STARTED_OUTSIDE_A_UNIT: &str = "WF_STARTED_OUTSIDE_A_UNIT";
pub const WF_EFFECT: &str = "WF_EFFECT";
pub const WF_PROMPT_FILE: &str = "WF_PROMPT_FILE";
pub const WF_REVIEW: &str = "WF_REVIEW";
pub const WF_SUBMIT: &str = "WF_SUBMIT";
pub const PROMPTS_DIR: &str = "prompts";

pub fn sent_prompt_path(
    state_dir: &Path,
    unit: tracker::UnitId,
    attempt: u32,
    seq: u32,
) -> PathBuf {
    state_dir
        .join(PROMPTS_DIR)
        .join(format!("{}.txt", crate::step_tag(unit, attempt, seq)))
}

pub fn unit_of_sent_prompt(path: &Path) -> Option<tracker::UnitId> {
    let step = path.file_stem()?.to_str()?.strip_prefix('t')?;
    let (unit, _) = step.split_once(".a")?;
    unit.parse().ok().map(tracker::UnitId)
}

impl Ask {
    pub fn prompt_as_sent(&self) -> String {
        prompt_with_tools_footer(&self.asked(), self)
    }

    pub(crate) fn asked(&self) -> String {
        format!("{}{}", self.prompt, read_first_section(&self.read_first))
    }
}

impl<'a> Cx<'a> {
    pub(crate) fn selected<T>(
        &mut self,
        input: T,
        worker: &dyn Worker,
    ) -> Result<Selected<T>, Stop> {
        let mut selected = Selected::new(input, worker);
        if let Some(finished) = self.legacy_worker_finished()? {
            let job = self.found_by_tag(self.next_seq)?;
            let command = job.as_ref().map(|job| job.spec.command.as_slice());
            selected.provider = (!worker.accepts_legacy_step(command, finished))
                .then(|| worker.provider().to_owned());
        }
        Ok(selected)
    }

    pub(crate) fn resolve(&self, choice: &WorkerChoice) -> Result<&'a dyn Worker, Error> {
        self.workers().resolve(choice)
    }

    fn workers(&self) -> Workers<'a> {
        Workers {
            default: self.worker,
            named: self.named_workers,
        }
    }

    fn worker_set(&self) -> Result<Option<Setting>, Error> {
        if self.settings.keeps_worker_choice {
            return Ok(None);
        }
        Ok(tracker::worker_setting(self.store.sql()?, &self.unit)?
            .filter(|setting| self.workers().has(named_in(Some(setting)))))
    }

    fn worker_set_for(&self, picked_by: &PickedBy) -> Result<Option<Setting>, Error> {
        match picked_by {
            PickedBy::Program | PickedBy::ConversationHeld => Ok(None),
            PickedBy::Settings(_) => self.worker_set(),
        }
    }

    fn workers_a_setting_may_send_the_next_to(&self, picked_by: &PickedBy) -> Vec<String> {
        match picked_by {
            PickedBy::Program => Vec::new(),
            _ if self.settings.keeps_worker_choice => Vec::new(),
            PickedBy::Settings(_) | PickedBy::ConversationHeld => self.workers().names(),
        }
    }

    pub(crate) fn choice_as_given(&self, choice: &WorkerChoice) -> Result<WorkerChoice, Error> {
        let set = self.worker_set_for(&PickedBy::of(choice))?;
        Ok(choice.clone().given_to(named_in(set.as_ref())))
    }

    pub(crate) fn who_held(
        &self,
        session: &SessionRef,
        (worker, choice): (&'a dyn Worker, WorkerChoice),
    ) -> Result<(&'a dyn Worker, WorkerChoice), Error> {
        Ok(match session.worker_a_setting_gave_it_to() {
            Some(name) => (self.workers().named(name)?, choice.given_to(name)),
            None => (worker, choice),
        })
    }

    pub fn session(&mut self, workspace: &Workspace, ask: &Ask) -> Result<Said, Stop> {
        let choice = ask.choice();
        let worker = if self.taken_by.is_some() {
            self.worker
        } else {
            self.resolve(&choice)?
        };
        let mut session = ask.clone();
        self.add_later_input(workspace, &mut session.read_first)?;
        self.gate_never_launched = None;
        self.unless_a_check_program_is_missing(&workspace.path, &session.may_run)?;
        let mut selected = self.selected(session, worker)?;
        if self.taken_by.is_some() || self.next_session_was_an_owners()? {
            selected.provider = None;
        }
        let selected = self.as_begun_by_another_build(SESSION_STEP, selected)?;
        let mut record: SessionRecord = self.step(SESSION_STEP, &selected, |cx, in_flight| {
            cx.run_session(
                workspace,
                &selected.input,
                (worker, choice.clone()),
                None,
                in_flight,
            )
        })?;
        self.unless_not_counted()?;
        if record.lost_tools {
            let held_by = self.who_held(&record.conversation(), (worker, choice))?;
            record =
                self.session_with_its_tools_back(workspace, &selected.input, held_by, &record)?;
            self.unless_not_counted()?;
        }
        let session = record.conversation();
        Ok(record.said.said(session))
    }

    pub fn previous_attempt(&self) -> Result<Option<PreviousAttempt>, Stop> {
        let Some(last) = self.attempt.checked_sub(1).filter(|last| *last > 0) else {
            return Ok(None);
        };
        let before = tracker::before_attempt(self.store.sql()?, self.unit.id, self.attempt)
            .map_err(Error::from)?;
        let ended: Vec<(i64, u32, String, Option<String>)> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, attempt, result, build FROM effect
                 WHERE unit = ?1 AND attempt < ?2 AND kind = 'session' AND result IS NOT NULL
                 ORDER BY attempt DESC, seq DESC",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![self.unit.id.0, self.attempt], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })?
                    .collect()
            })
            .map_err(Error::from)?;
        for (effect, attempt, result, began_by) in ended {
            let record: Option<SessionRecord> = crate::journal::read_journaled(
                effect,
                "result",
                &result,
                began_by.as_deref(),
                &self.settings.build,
            )?;
            if let Some(record) = record {
                return Ok(Some(PreviousAttempt::of(attempt, record, before)));
            }
        }
        Ok(Some(PreviousAttempt {
            attempt: last,
            said: "no_session",
            text: String::new(),
            kept: None,
            ended: before.ended,
            owner_said: before.owner_said,
        }))
    }

    pub(crate) fn run_session(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
        (worker, choice): (&dyn Worker, WorkerChoice),
        never_resumed: Option<&str>,
        in_flight: crate::journal::InFlight,
    ) -> Result<SessionRecord, Stop> {
        if let Some(taken) = self.taken_by {
            return self.hand_session(taken, workspace, ask, in_flight);
        }
        let submit_command = self.settings.submit_command.clone();
        let told = Ask {
            prompt: format!("{}{}", ask.prompt, self.told_of_brought_commits()?),
            ..ask.clone()
        };
        let worker_ask = WorkerAsk {
            worker,
            picked_by: match (never_resumed, &ask.continues) {
                (Some(_), Some(session)) => PickedBy::who_held(session, &choice),
                _ => PickedBy::of(&choice),
            },
            prompt: &|tools| match tools {
                true => told.prompt_as_sent(),
                false => prompt_with_footer(&told.asked(), &submit_command),
            },
            time_limit: ask.time_limit,
            memory_max: ask.memory_max,
            memory_needed: ask.memory_needed,
            slots: &ask.slots,
            may_run: &ask.may_run,
            may_start: &ask.may_start,
            silent_after: ask.silence_limit(),
            choice,
            continues: ask.continues.as_ref(),
            attempt_goes_on_unserved: false,
        };
        let worked = self.run_worker(&workspace.path, &worker_ask, in_flight)?;
        let lost_tools = self.lost_its_tools(
            &workspace.path,
            &worker_ask,
            &worked,
            in_flight.effect,
            never_resumed,
        )?;
        let waited = &worked.waited;
        let said = match worked.submitted.clone().map(Submission::parts) {
            Some((Submitted::Waits, report, Some(job))) => SaidRecord::Waits {
                started: self.started_by_session(in_flight.effect, job, &ask.may_start)?,
                report,
            },
            Some((Submitted::Waits, report, None)) => SaidRecord::Lost {
                how: format!("submitted waits naming no job: {report}"),
            },
            Some((Submitted::Done, report, _)) => {
                let git = self.git().with_commits(&worked.commits);
                let title = self.commit_title(workspace, in_flight.seq, &report)?;
                let message = format!("{title}\n\n{report}");
                let trees = self.hold_tree_while_claimed()?;
                git.commit_all(&workspace.path, &message)
                    .map_err(Error::from)?;
                self.number_what_a_session_left(&git, &trees, &workspace.path, in_flight.seq)?;
                let commit = git.head(&workspace.path).map_err(Error::from)?;
                drop(trees);
                SaidRecord::Done { commit, report }
            }
            Some((Submitted::Cant, why, _)) => SaidRecord::Cant { why },
            Some((Submitted::Needs, question, _)) => SaidRecord::Needs {
                question,
                asked: tracker::asked_in(self.store.sql()?, in_flight.effect)
                    .map_err(Error::from)?,
            },
            Some((Submitted::HandsBack, why, _)) => SaidRecord::HandsBack { why },
            Some((
                other @ (Submitted::Pass | Submitted::Fix | Submitted::AnotherApproach),
                report,
                _,
            )) => SaidRecord::Lost {
                how: format!(
                    "submitted {}, an outcome of a review, not of a session: {report}",
                    other.stored()
                ),
            },
            None => match &worked.unserved {
                Some(unserved) => SaidRecord::Lost {
                    how: unserved.to_string(),
                },
                None if worked.waited.silent || worked.ended_well() => SaidRecord::Silent,
                None => SaidRecord::Lost {
                    how: worked
                        .transcript
                        .failure
                        .clone()
                        .unwrap_or_else(|| ended_in_words(waited, ask.time_limit)),
                },
            },
        };
        let kept = match &said {
            SaidRecord::Done { .. } => None,
            _ if lost_tools => None,
            left => self.keep_left_work(workspace, in_flight.seq, left, &worked.commits)?,
        };
        let record = SessionRecord {
            said,
            job: Some(waited.job.id.0),
            kept,
            session: Some(worked.session.id().to_owned()),
            thread: None,
            owner: worked.session.owner,
            lost_tools,
        };
        self.log_session(&record, in_flight.effect, &waited.job, &worked.transcript);
        Ok(record)
    }

    pub(crate) fn run_worker(
        &mut self,
        dir: &Path,
        ask: &WorkerAsk<'_>,
        in_flight: crate::journal::InFlight,
    ) -> Result<Worked, Stop> {
        let found = self.found_by_tag(in_flight.seq)?;
        let resumed = found.is_some();
        let tree = found
            .is_none()
            .then(|| TreeAtStart::of(&self.git(), dir))
            .flatten();
        let (job, ask, pinned, prompt_bytes) = match found {
            Some(job) => {
                let set = tracker::started_with(self.store.sql()?, in_flight.effect)
                    .map_err(Error::from)?
                    .use_worker()
                    .cloned();
                let ask = ask.given_by(set, self.workers())?;
                (job, ask, self.kept_start(in_flight.effect)?, None)
            }
            None => {
                let (job, started) = self.start_session(dir, ask, in_flight)?;
                (
                    job,
                    started.ask,
                    Some(started.start),
                    Some(started.prompt.len()),
                )
            }
        };
        let (ask, worker) = (&ask, ask.worker);
        let started_with =
            tracker::started_with(self.store.sql()?, in_flight.effect).map_err(Error::from)?;
        let choice = as_set(&ask.choice, &started_with);
        tracing::info!(
            name: "worker.selected",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = in_flight.effect,
            job = job.id.0,
            session = pinned.as_ref().map(SessionStart::id),
            worker = ask.choice.name.as_deref().unwrap_or("default"),
            provider = worker.provider(),
            model = worker.asked_model(&choice),
            effort = worker.asked_effort(&choice).map(Effort::name),
            effort_set = started_with.effort().map(Effort::name),
            permission_mode = worker
                .asked_permission_mode(&choice)
                .map(PermissionMode::name),
            prompt_bytes,
            commit = tree.as_ref().map(|tree| tree.commit.as_str()),
            uncommitted_files = tree.as_ref().map(TreeAtStart::uncommitted),
            "worker.selected"
        );
        let is_a_try = self.session_is_a_try(worker.plan(), job.launched_at);
        let waited = self.wait(
            job.id,
            ask.time_limit,
            Some(Watch {
                worker,
                effect: in_flight.effect,
                checks: ask.may_run,
                starts: ask.may_start,
                whole_limit: whole_session_limit(ask.time_limit, ask.may_run),
                silent_after: ask.silent_after,
                resumed,
            }),
        )?;
        let submitted = self.take_submission(in_flight.effect)?;
        let mut transcript = worker.read(&waited.job.spec.output);
        transcript.worker = ask.choice.name.clone();
        transcript.provider = worker.provider().to_owned();
        transcript.outage_ended = transcript.outage_ended.or(waited.unreachable.clone());
        let session = pinned.unwrap_or_else(|| {
            if let Some(earlier) = ask.continues
                && worker.provider() == "claude"
                && transcript.native_id.as_deref() == Some(earlier.id())
            {
                return SessionStart::Continues {
                    id: earlier.id().to_owned(),
                };
            }
            SessionStart::Fresh {
                id: fresh_session_id(self.store.sessions_from(), in_flight.effect),
            }
        });
        let session = Self::conversation(dir, ask, &session, &transcript);
        let now = self.clock.now();
        let ended_at = waited.job.ended_at.unwrap_or(now).min(now);
        let missing = jobs::program_missing(self.store.sql()?, &waited.job).map_err(Error::from)?;
        let nothing_ran = missing.is_some().then_some(0);
        let used = tracker::SessionUsed {
            input_tokens: nothing_ran.or(transcript.input_tokens),
            cached_input_tokens: nothing_ran.or(transcript.cached_input_tokens),
            output_tokens: nothing_ran.or(transcript.output_tokens),
            tokens_are_partial: transcript.tokens_are_partial,
            ran: ended_at
                .duration_since(waited.job.launched_at)
                .saturating_sub(waited.job.asleep_in_all())
                .max(SignedDuration::ZERO),
        };
        self.session_used = Some((in_flight.effect, used));
        if missing.is_none() {
            self.program_started(&waited.job, now);
        }
        let unserved = missing
            .map(Unserved::ProgramMissing)
            .or_else(|| transcript.unserved())
            .filter(|_| submitted.is_none());
        let mut commits = self.repo.commits.clone();
        if let crate::Commits::Operator { model, .. } = &mut commits {
            *model = transcript
                .reported_model
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| worker.asked_model(&choice))
                .unwrap_or_else(|| worker.provider())
                .to_owned();
        }
        let mut worked = Worked {
            commits,
            transcript,
            waited,
            submitted,
            session,
            unserved,
        };
        if worked.submitted.is_none()
            && worked.unserved.is_none()
            && worked.ended_well()
            && crate::submit::take_held_done(
                self.store,
                (self.unit.id, self.attempt, in_flight.effect),
                dir,
                now,
            )?
        {
            worked.submitted = self.take_submission(in_flight.effect)?;
        }
        self.prompt_was_read(&worked, in_flight.effect, now)?;
        let ran = SessionRan {
            launched_at: worked.waited.job.launched_at,
            ended_at,
            was_served: worked.used_a_tool(),
        };
        if let Some(plan) = worker.plan() {
            let limits = &worked.transcript.rate_limits;
            self.keep_in_usage_file(Some(plan), |path| {
                take_last_reading(plan, path, limits, ran, now)
            });
        }
        if let Some(mut unserved) = worked.unserved.take() {
            if is_a_try && !ran.was_served {
                unserved = unserved.of_a_try();
            }
            let worker = NamedWorker::of(ask.choice.name.as_deref(), worker);
            let unserved = self.keep_unserved(worker, unserved, ran, now);
            if !ask.attempt_goes_on_unserved {
                self.do_not_count(&unserved.to_string(), unserved.cause(), ran)?;
            }
            worked.unserved = Some(unserved);
        } else if worked.submitted.is_none()
            && !ask.attempt_goes_on_unserved
            && jobs::launch_went_unanswered(self.store.sql()?, worked.waited.job.id)
                .map_err(Error::from)?
        {
            if !self.asks_again_if_this_repair_is_lost() {
                let why = self.with_the_repairs_lost_before(SESSION_NEVER_STARTED);
                self.do_not_count(&why, Cause::Harness, ran)?;
            }
        } else if let Some(since) = worked.served_since(ended_at) {
            self.served_since(worker.plan(), ran.launched_at);
            self.keep_in_usage_file(worker.plan(), |path| take_served(path, since, now));
        }
        Ok(worked)
    }

    fn starting<'w>(
        &mut self,
        dir: &Path,
        ask: WorkerAsk<'w>,
        in_flight: crate::journal::InFlight,
    ) -> Result<Starting<'w>, Stop> {
        let start = self.pin_start(dir, &ask, in_flight.effect)?;
        let tools_command = self
            .settings
            .tools_command
            .clone()
            .filter(|_| ask.worker.speaks_mcp());
        let prompt = self.with_messages_told((ask.prompt)(tools_command.is_some()), in_flight)?;
        let prompt = crate::prompt_for_worker(ask.worker, &ask.choice, prompt);
        let env = SessionEnv {
            submit_command: self.settings.submit_command.clone(),
            may_run: ask.may_run.to_vec(),
            workspace: dir.to_path_buf(),
            tools_command,
            choice: ask.choice.clone(),
            session: start.clone(),
        };
        self.write_prompt(in_flight.seq, &prompt)?;
        let program = match ask.worker.program() {
            Some(program) => Some(program.to_owned()),
            None => ask
                .worker
                .command_with_env(&prompt, &env, self.passed_env)
                .map_err(Error::Worker)?
                .into_iter()
                .next(),
        };
        Ok(Starting {
            ask,
            start,
            env,
            prompt,
            program: program.unwrap_or_default(),
        })
    }

    fn start_session<'w>(
        &mut self,
        dir: &Path,
        ask: &WorkerAsk<'w>,
        in_flight: crate::journal::InFlight,
    ) -> Result<(jobs::Job, Starting<'w>), Stop>
    where
        'a: 'w,
    {
        let workers = self.workers();
        let set = self.worker_set_for(&ask.picked_by)?;
        let first = self.starting(dir, ask.given_by(set, workers)?, in_flight)?;
        let starting = RefCell::new(first);
        let whose_turn = |cx: &mut Cx<'_>| -> Result<WhoseTurn, Stop> {
            let set = cx.worker_set_for(&ask.picked_by)?;
            let given_to = named_in(starting.borrow().ask.picked_by.setting()).to_owned();
            if named_in(set.as_ref()) != given_to {
                let next = cx.starting(dir, ask.given_by(set, workers)?, in_flight)?;
                starting.replace(next);
            }
            let starting = starting.borrow();
            Ok(WhoseTurn {
                plan: starting.ask.worker.plan(),
                program: starting.program.clone(),
            })
        };
        let command = |cx: &mut Cx<'_>| -> Result<Vec<String>, Stop> {
            let starting = starting.borrow();
            let worker = starting.ask.worker;
            let env = SessionEnv {
                choice: cx.choice_as_set_now(&starting.ask, in_flight.effect)?,
                ..starting.env.clone()
            };
            worker.validate(&env).map_err(Error::Worker)?;
            Ok(worker
                .command_with_env(&starting.prompt, &env, cx.passed_env)
                .map_err(Error::Worker)?)
        };
        let prompt_file =
            sent_prompt_path(self.state_dir, self.unit.id, self.attempt, in_flight.seq);
        let mut vars = BTreeMap::from([
            (
                String::from(WF_STATE_DIR),
                self.state_dir.to_string_lossy().into_owned(),
            ),
            (String::from(WF_UNIT), self.unit.id.to_string()),
            (String::from(WF_ATTEMPT), self.attempt.to_string()),
            (String::from(WF_EFFECT), in_flight.effect.to_string()),
            (
                String::from(WF_PROMPT_FILE),
                prompt_file.to_string_lossy().into_owned(),
            ),
            (
                String::from(WF_SUBMIT),
                shell_join(&self.settings.submit_command),
            ),
        ]);
        self.settings.set_session_path(&mut vars);
        let command_now = command(self)?;
        let job = self.launch_within(
            in_flight.seq,
            Launch {
                sandbox: None,
                command: command_now,
                dir,
                env: vars,
                memory_max: ask.memory_max,
                memory_needed: ask.memory_needed,
                slots: ask.slots.to_vec(),
                merge_check: false,
            },
            None,
            None,
            Some(StartsSession {
                whose_turn: &whose_turn,
                command: &command,
            }),
        )?;
        Ok((job, starting.into_inner()))
    }

    fn choice_as_set_now(
        &mut self,
        ask: &WorkerAsk<'_>,
        effect: i64,
    ) -> Result<WorkerChoice, Stop> {
        let (worker, choice) = (ask.worker, &ask.choice);
        let name = choice.name.as_deref().unwrap_or(DEFAULT_WORKER);
        let mut settings = tracker::session_settings(self.store.sql()?, &self.unit, name)
            .map_err(Error::from)?
            .with_worker(ask.picked_by.setting().cloned());
        if worker.pinned_model().is_some() {
            settings = settings.without_model();
        }
        let started_at = StartedAt {
            worker: name.to_owned(),
            provider: worker.provider().to_owned(),
            at: stated(worker, choice, &settings),
            without_settings: stated(worker, choice, &SessionSettings::default()),
            follows_settings: FollowsSettings {
                to_workers: self.workers_a_setting_may_send_the_next_to(&ask.picked_by),
                model: follows_a_set_model(worker),
                effort: follows_a_set_effort(worker),
            },
        };
        let conn = self.store.sql()?;
        if settings != tracker::started_with(conn, effect).map_err(Error::from)?
            || tracker::started_at(conn, effect).map_err(Error::from)? != Some(started_at.clone())
        {
            let change = self.store.change().map_err(Error::from)?;
            crate::journal::refuse_unless_live(
                self.fence,
                change.sql(),
                self.unit.id,
                self.attempt,
            )?;
            tracker::keep_started_with(change.sql(), effect, &settings).map_err(Error::from)?;
            tracker::keep_started_at(change.sql(), effect, &started_at).map_err(Error::from)?;
            change.commit().map_err(Error::from)?;
        }
        Ok(as_set(choice, &settings))
    }

    fn program_started(&self, job: &jobs::Job, now: jiff::Timestamp) {
        let lost = job
            .ending
            .as_ref()
            .is_none_or(|ending| matches!(ending.ended, jobs::Ended::Lost { .. }));
        if let Some(program) = job.spec.command.first().filter(|_| !lost)
            && let Err(error) =
                missing_program::started(self.state_dir, program, job.launched_at, now)
        {
            tracing::warn!(name: "missing_program.not_kept", program, why = %error, "missing_program.not_kept");
        }
    }

    fn keep_unserved(
        &self,
        worker: NamedWorker<'_>,
        mut unserved: Unserved,
        ran: SessionRan,
        now: jiff::Timestamp,
    ) -> Unserved {
        match &mut unserved {
            Unserved::Limit(words) => self.keep_in_usage_file(worker.plan, |path| {
                take_limit_hit(path, words, ran.ended_at, now)
            }),
            Unserved::Outage(words) => {
                self.keep_in_usage_file(worker.plan, |path| take_outage(path, words, ran, now));
            }
            Unserved::SignIn(words) => self.keep_in_usage_file(worker.plan, |path| {
                take_sign_in_refused(path, words, ran, now)
            }),
            Unserved::ProgramMissing(program) => {
                let since =
                    missing_program::could_not_start(self.state_dir, program, worker, ran, now)
                        .unwrap_or_else(|error| {
                            tracing::warn!(name: "missing_program.not_kept", program = program.as_str(), why = %error, "missing_program.not_kept");
                            ran.ended_at
                        });
                *program = missing_program::missing_since(program, since);
            }
        }
        unserved
    }

    fn do_not_count(&mut self, why: &str, cause: Cause, ran: SessionRan) -> Result<(), Stop> {
        if self.fence != crate::Fence::Claim {
            return Ok(());
        }
        tracker::Runs::new(self.store)
            .do_not_count_with_cause(self.unit.id, self.attempt, why, cause, ran.ended_at)
            .map_err(Error::from)?;
        Ok(())
    }

    pub(crate) fn unless_not_counted(&self) -> Result<(), Stop> {
        if self.fence != crate::Fence::Claim {
            return Ok(());
        }
        match tracker::not_counted(self.store.sql()?, self.unit.id, self.attempt)
            .map_err(Error::from)?
        {
            Some(why) => Err(Stop::CalledOff { why }),
            None => Ok(()),
        }
    }

    fn kept_start(&self, effect: i64) -> Result<Option<SessionStart>, Stop> {
        let kept: Option<String> = self
            .store
            .sql()?
            .query_row(
                "SELECT session_start FROM effect WHERE id=?1",
                [effect],
                |row| row.get(0),
            )
            .map_err(Error::from)?;
        Ok(kept
            .map(|start| serde_json::from_str(&start))
            .transpose()
            .map_err(Error::from)?)
    }

    fn pin_start(
        &mut self,
        dir: &Path,
        ask: &WorkerAsk<'_>,
        effect: i64,
    ) -> Result<SessionStart, Stop> {
        let start = self.session_start(dir, ask, effect);
        if self.kept_start(effect)?.as_ref() == Some(&start) {
            return Ok(start);
        }
        let change = self.store.change().map_err(Error::from)?;
        crate::journal::refuse_unless_live(self.fence, change.sql(), self.unit.id, self.attempt)?;
        change
            .sql()
            .execute(
                "UPDATE effect SET session_start=?1 WHERE id=?2",
                params![serde_json::to_string(&start).map_err(Error::from)?, effect],
            )
            .map_err(Error::from)?;
        change.commit().map_err(Error::from)?;
        Ok(start)
    }

    fn conversation(
        dir: &Path,
        ask: &WorkerAsk<'_>,
        session: &SessionStart,
        transcript: &Transcript,
    ) -> SessionRef {
        let worker = ask.worker;
        let id = session.session_id(ask.continues).to_owned();
        let native = transcript.native_id.clone().or_else(|| match session {
            SessionStart::Continues { id } => Some(id.clone()),
            SessionStart::Fresh { id } if !worker.assigns_native_id() => Some(id.clone()),
            _ => None,
        });
        let owner =
            (ask.choice.name.is_some() || worker.provider() != "claude").then(|| Conversation {
                name: ask.choice.name.clone(),
                provider: worker.provider().to_owned(),
                native,
                workspace: dir.to_owned(),
                given_by_a_setting: ask.was_given_by_a_setting(),
            });
        SessionRef {
            id: id.into(),
            owner: owner.map(Box::new),
        }
    }

    fn session_start(&self, dir: &Path, ask: &WorkerAsk<'_>, effect: i64) -> SessionStart {
        let fresh = SessionStart::Fresh {
            id: fresh_session_id(self.store.sessions_from(), effect),
        };
        let Some(earlier) = ask.continues else {
            return fresh;
        };
        match Self::continuable(dir, ask, earlier) {
            Ok(id) => SessionStart::Continues { id: id.to_owned() },
            Err(why) => {
                tracing::info!(
                    name: "session.fresh_instead",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    effect,
                    continues = earlier.id(),
                    session = fresh.id(),
                    why,
                    "session.fresh_instead"
                );
                fresh
            }
        }
    }

    pub(crate) fn continuable<'s>(
        dir: &Path,
        ask: &WorkerAsk<'_>,
        earlier: &'s SessionRef,
    ) -> Result<&'s str, String> {
        let native = match &earlier.owner {
            Some(owner) if owner.provider == OWNERS_SESSION => {
                Err("that conversation belongs to a session someone opened")
            }
            Some(owner)
                if owner.name != ask.choice.name || owner.provider != ask.worker.provider() =>
            {
                Err("the worker changed")
            }
            Some(owner) if owner.workspace != dir => Err("the work tree changed"),
            Some(owner) => owner
                .native
                .as_deref()
                .ok_or("the worker reported no conversation id"),
            None if ask.choice.name.is_none() && ask.worker.provider() == "claude" => {
                Ok(earlier.id())
            }
            None => Err("only the default Claude worker can continue a legacy session"),
        };
        native
            .map_err(String::from)
            .and_then(|id| ask.worker.can_continue(id, dir).map(|()| id))
    }

    fn keep_left_work(
        &self,
        workspace: &Workspace,
        seq: u32,
        left: &SaidRecord,
        commits: &crate::Commits,
    ) -> Result<Option<String>, Stop> {
        let git = self.git().with_commits(commits);
        let title = self.commit_title(workspace, seq, left.reported())?;
        let message = left_work_message(
            &title,
            self.attempt,
            &format!("whose session ended {}", left.ended_in_words()),
        );
        let trees = self.hold_tree_while_claimed()?;
        git.commit_all(&workspace.path, &message)
            .map_err(Error::from)?;
        let head = git.head(&workspace.path).map_err(Error::from)?;
        drop(trees);
        Ok((head != workspace.head).then_some(head))
    }

    fn write_prompt(&self, seq: u32, prompt: &str) -> Result<PathBuf, Error> {
        let dir = self.state_dir.join(PROMPTS_DIR);
        std::fs::create_dir_all(&dir).map_err(|source| Error::Io {
            what: "create",
            path: dir.clone(),
            source,
        })?;
        let path = sent_prompt_path(self.state_dir, self.unit.id, self.attempt, seq);
        std::fs::write(&path, prompt).map_err(|source| Error::Io {
            what: "write",
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }

    pub(crate) fn take_submission(&self, effect: i64) -> Result<Option<Submission>, Error> {
        let row = crate::submit::act_on_submission(
            self.store.sql()?,
            (self.unit.id, self.attempt, effect),
            crate::submit::ActedOn::Result,
        )?;
        row.map(|row| {
            let corrupt = |column, value| Error::Corrupt {
                effect,
                column,
                value,
            };
            let findings = match row.findings {
                None => Vec::new(),
                Some(kept) => {
                    serde_json::from_str(&kept).map_err(|_| corrupt("submission.findings", kept))?
                }
            };
            Ok(Submission {
                outcome: Submitted::from_stored(&row.outcome)
                    .ok_or_else(|| corrupt("submission.outcome", row.outcome))?,
                report: row.report,
                job: row.job.map(JobId),
                findings,
            })
        })
        .transpose()
    }

    pub(crate) fn started_by_session(
        &self,
        effect: i64,
        job: JobId,
        may_start: &[Run],
    ) -> Result<Started, Error> {
        let found = jobs::load_job(self.store.sql()?, job)?;
        let corrupt = || Error::Corrupt {
            effect,
            column: "job.tag",
            value: found.tag.clone().unwrap_or_default(),
        };
        let tag = found
            .tag
            .as_deref()
            .and_then(SessionJobTag::parse)
            .ok_or_else(corrupt)?;
        let run = may_start.get(tag.offered).ok_or_else(corrupt)?;
        Ok(Started {
            name: run.as_started(&found.spec.command).name,
            job,
            time_limit: run.time_limit,
            output: found.spec.output.clone(),
        })
    }

    fn log_session(
        &self,
        record: &SessionRecord,
        effect: i64,
        job: &jobs::Job,
        transcript: &Transcript,
    ) {
        log_session_ended(&SessionEnded {
            unit: self.unit.id,
            attempt: self.attempt,
            effect,
            job: job.id,
            workspace: &job.spec.dir,
            submit_command: &self.settings.submit_command,
            said: &record
                .said
                .clone()
                .said(SessionRef::of(record.session.clone().unwrap_or_default())),
            transcript,
        });
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{Ask, prompt_with_footer, prompt_with_tools_footer, shell_join};
    use crate::check::RunCheck;
    use crate::command::Run;

    #[test]
    fn a_sent_prompts_file_names_its_unit() {
        let unit = tracker::UnitId(14);
        let path = super::sent_prompt_path(std::path::Path::new("state"), unit, 2, 31);
        assert_eq!(super::unit_of_sent_prompt(&path), Some(unit));
        let other = std::path::Path::new("state/prompts/notes.txt");
        assert_eq!(super::unit_of_sent_prompt(other), None);
    }

    #[test]
    fn the_tools_footer_names_the_submit_tool_each_outcome_and_the_checks_by_name() {
        let mut ask = Ask {
            prompt: String::from("Fix it."),
            time_limit: SignedDuration::from_mins(10),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: vec![RunCheck {
                name: String::from("tests"),
                command: vec![String::from("cargo"), String::from("test")],
                time_limit: SignedDuration::from_mins(5),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: crate::MustRunTests::OnATarget,
            }],
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: Vec::new(),
            worker: None,
            continues: None,
            silent_after: None,
            asks_once_for: Vec::new(),
        };
        let prompt = prompt_with_tools_footer("Fix it.", &ask);
        assert!(!prompt.contains("start_job"), "{prompt}");
        assert!(!prompt.contains("`waits`"), "{prompt}");
        assert!(prompt.starts_with("Fix it.\n\n---\n"), "{prompt}");
        assert!(prompt.contains("calling the `submit` tool (mcp__wf__submit) once"));
        for outcome in ["`done`", "`cant`", "`needs`", "`hands_back`"] {
            assert!(prompt.contains(outcome), "{outcome}: {prompt}");
        }
        assert!(prompt.contains("`run_check` tool (mcp__wf__run_check)"));
        assert!(prompt.contains("Checks: `tests`."));
        assert!(
            prompt.contains("may answer that the check is still running"),
            "{prompt}"
        );
        assert!(
            prompt.contains("call `run_check` again with the same check to keep waiting"),
            "{prompt}"
        );
        assert!(prompt.contains("poll it with sleep"), "{prompt}");
        assert!(prompt.contains("Submitting ends the session"), "{prompt}");
        assert!(
            prompt.contains("not recorded does not count: do what the answer says"),
            "{prompt}"
        );
        assert!(
            prompt.contains("look first with `past_answers` (mcp__wf__past_answers)")
                && prompt.contains("ask with `ask_owner` (mcp__wf__ask_owner)"),
            "{prompt}"
        );
        assert!(!prompt.contains("--outcome"));
        assert!(!prompt.contains('{'), "{prompt}");
        ask.may_start.push(Run {
            name: String::from("sweep"),
            command: vec![String::from("./sweep.sh")],
            time_limit: SignedDuration::from_mins(45),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        });
        let with_jobs = prompt_with_tools_footer("Fix it.", &ask);
        assert!(
            with_jobs.contains("`start_job` tool (mcp__wf__start_job)")
                && with_jobs.contains("`job` tool (mcp__wf__job)")
                && with_jobs.contains("Jobs: `sweep` (limit 45m).")
                && with_jobs.contains("- `waits` with `job`"),
            "{with_jobs}"
        );
        assert!(!with_jobs.contains('{'), "{with_jobs}");
        ask.may_start.clear();
        ask.may_run.clear();
        let bare = prompt_with_tools_footer("Fix it.", &ask);
        assert!(!bare.contains("run_check"), "{bare}");
        assert!(!bare.contains("read_inputs"), "{bare}");
        assert!(bare.ends_with("Only make an intermediate commit if the factory asks for one. Leave the final commit to the harness."));
    }

    #[test]
    fn the_footer_names_the_submit_command_as_a_shell_would_read_it() {
        let words = vec![String::from("/opt/my tools/wf"), String::from("submit")];
        assert_eq!(shell_join(&words), "'/opt/my tools/wf' submit");
        let prompt = prompt_with_footer("Fix it.", &words);
        assert!(prompt.starts_with("Fix it.\n\n---\n"), "{prompt}");
        assert!(
            prompt
                .contains("`'/opt/my tools/wf' submit --outcome done --report \"<what you did>\"`")
        );
        assert!(prompt.contains("--outcome hands-back"));
        assert!(prompt.contains("Avoid running `gh` in the shell"));
        assert!(prompt.contains("Submitting ends the session"), "{prompt}");
        assert!(
            !prompt.contains("ask_owner"),
            "no tool to ask with: {prompt}"
        );
        assert!(prompt.contains("Only make an intermediate commit if the factory asks for one. Leave the final commit to the harness."));
        assert!(!prompt.contains("{submit}"));
    }

    #[test]
    fn a_quote_inside_a_word_survives() {
        assert_eq!(shell_join(&[String::from("it's")]), "'it'\\''s'");
        assert_eq!(shell_join(&[String::new()]), "''");
    }
}
