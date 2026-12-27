pub mod checkout;
pub mod decisions;
pub(crate) mod heavy_commands;
pub mod served_tools;
pub mod shell;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::commands::table;
use crate::output::Render;

pub const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];
pub const READ_TOOL: &str = "Read";
pub const GREP_TOOL: &str = "Grep";
pub const BASH_TOOL: &str = "Bash";
pub const UNKNOWN_KIND: &str = "unknown";
pub const TRANSCRIPT_KIND: &str = "transcript";
pub const SUBAGENT_KIND: &str = "subagent";
#[deprecated(note = "use OPERATOR_KIND")]
pub const OWNER_KIND: &str = OPERATOR_KIND;
pub const OPERATOR_KIND: &str = "owner-session";
const SUBAGENTS_FOLDER: &str = "subagents";
const EXAMPLE_CHARS: usize = 400;
const SHOWN_CHARS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(untagged)]
pub enum SessionKey {
    OfUnit {
        unit: i64,
        attempt: i64,
        job: Option<i64>,
    },
    OfTranscript {
        file: usize,
        by_subagent: bool,
    },
    OfOwner {
        holder: usize,
    },
    OfSubagent {
        subagent: usize,
    },
}

impl SessionKey {
    pub fn unit(self) -> Option<i64> {
        match self {
            SessionKey::OfUnit { unit, .. } => Some(unit),
            SessionKey::OfTranscript { .. }
            | SessionKey::OfOwner { .. }
            | SessionKey::OfSubagent { .. } => None,
        }
    }

    pub fn attempt(self) -> Option<i64> {
        match self {
            SessionKey::OfUnit { attempt, .. } => Some(attempt),
            SessionKey::OfTranscript { .. }
            | SessionKey::OfOwner { .. }
            | SessionKey::OfSubagent { .. } => None,
        }
    }

    pub fn job(self) -> Option<i64> {
        match self {
            SessionKey::OfUnit { job, .. } => job,
            SessionKey::OfTranscript { .. }
            | SessionKey::OfOwner { .. }
            | SessionKey::OfSubagent { .. } => None,
        }
    }

    pub fn without_job(self) -> SessionKey {
        match self {
            SessionKey::OfUnit { unit, attempt, .. } => SessionKey::OfUnit {
                unit,
                attempt,
                job: None,
            },
            SessionKey::OfTranscript { .. }
            | SessionKey::OfOwner { .. }
            | SessionKey::OfSubagent { .. } => self,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Session {
    key: SessionKey,
    run: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Session,
    Review,
}

impl Step {
    pub fn tool_event(self) -> &'static str {
        match self {
            Step::Session => TOOL_EVENT,
            Step::Review => REVIEW_TOOL_EVENT,
        }
    }

    pub fn ended_event(self) -> &'static str {
        match self {
            Step::Session => SESSION_EVENT,
            Step::Review => REVIEW_EVENT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedCall {
    pub event: Option<i64>,
    pub at_micros: Option<i64>,
    pub session: SessionKey,
    pub step: Step,
    pub n: i64,
    pub tool: String,
    pub input: String,
    pub cwd: Option<PathBuf>,
}

impl LoggedCall {
    pub fn input_reached_limit(&self) -> bool {
        let chars = self.input.chars().count();
        let logged_before_commands_kept_more =
            matches!(self.session, SessionKey::OfUnit { job: None, .. });
        match self.tool.as_str() {
            BASH_TOOL => {
                chars == lane::BASH_COMMAND_CHARS
                    || (logged_before_commands_kept_more && chars == lane::TOOL_INPUT_CHARS)
            }
            _ => chars == lane::TOOL_INPUT_CHARS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoggedEnd {
    pub event: i64,
    pub at_micros: i64,
    pub session: SessionKey,
    pub step: Step,
    pub effect: Option<i64>,
    pub tool_calls: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Subagent {
    pub started_by: SessionKey,
    pub id: String,
    pub agent_type: Option<String>,
    pub calls: Vec<LoggedCall>,
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub providers: HashMap<SessionKey, String>,
    pub calls: Vec<LoggedCall>,
    pub subagents: Vec<Subagent>,
    pub ends: Vec<LoggedEnd>,
    pub kinds: HashMap<i64, String>,
    pub workspaces: HashMap<SessionKey, PathBuf>,
    pub submit_commands: HashMap<SessionKey, String>,
}

impl Sources {
    fn add_subagents_call(&mut self, started_by: SessionKey, row: &logdb::EventRow) {
        let id = text(&row.fields, SUBAGENT_FIELD);
        let known = self
            .subagents
            .iter()
            .position(|known| known.started_by == started_by && known.id == id);
        let subagent = known.unwrap_or(self.subagents.len());
        let session = SessionKey::OfSubagent { subagent };
        if known.is_none() {
            if let Some(workspace) = self.workspaces.get(&started_by).cloned() {
                self.workspaces.insert(session, workspace);
            }
            self.subagents.push(Subagent {
                started_by,
                id,
                agent_type: row.fields["subagent_type"].as_str().map(str::to_owned),
                calls: Vec::new(),
            });
        }
        let calls = &mut self.subagents[subagent].calls;
        calls.push(LoggedCall {
            event: Some(row.id),
            at_micros: Some(row.at_micros),
            session,
            step: Step::Session,
            n: i64::try_from(calls.len()).unwrap_or(i64::MAX),
            tool: text(&row.fields, "tool"),
            input: text(&row.fields, "input"),
            cwd: None,
        });
    }

    fn kind_of(&self, session: SessionKey) -> &str {
        match session {
            SessionKey::OfUnit { unit, .. } => {
                self.kinds.get(&unit).map_or(UNKNOWN_KIND, String::as_str)
            }
            SessionKey::OfTranscript {
                by_subagent: false, ..
            } => TRANSCRIPT_KIND,
            SessionKey::OfTranscript {
                by_subagent: true, ..
            } => SUBAGENT_KIND,
            SessionKey::OfOwner { .. } => OPERATOR_KIND,
            SessionKey::OfSubagent { .. } => SUBAGENT_KIND,
        }
    }
}

impl LoggedCall {
    pub fn submits(&self, submit: Option<&shell::SubmitCommand>) -> bool {
        self.tool == lane::served_name(lane::SUBMIT_TOOL)
            || (self.tool == BASH_TOOL
                && submit.is_some_and(|submit| {
                    shell::pipelines(&self.input)
                        .iter()
                        .any(|pipeline| submit.runs(pipeline))
                }))
    }

    pub fn edits(&self, workspaces: &HashMap<SessionKey, PathBuf>) -> bool {
        EDIT_TOOLS.contains(&self.tool.as_str())
            || (self.tool == BASH_TOOL
                && shell::writes_file(&self.input, self.directory(workspaces)))
    }

    pub fn directory<'a>(
        &'a self,
        workspaces: &'a HashMap<SessionKey, PathBuf>,
    ) -> Option<&'a Path> {
        self.cwd
            .as_ref()
            .or_else(|| workspaces.get(&self.session))
            .map(PathBuf::as_path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Spread {
    pub median: f64,
    pub p90: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolShare {
    pub tool: String,
    pub calls: usize,
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BeforeFirstEdit {
    pub calls: Spread,
    pub share: Spread,
    pub sessions_without_an_edit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recurring {
    pub shape: String,
    pub sessions: usize,
    pub calls: usize,
    pub example: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TheirSubagents {
    pub subagents: usize,
    pub calls: usize,
    pub calls_by_type: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KindReport {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub calls_by_provider: BTreeMap<String, usize>,
    pub kind: String,
    pub step: Step,
    pub sessions: usize,
    pub calls: usize,
    pub calls_per_session: Spread,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub their_subagents: Option<TheirSubagents>,
    pub by_tool: Vec<ToolShare>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_first_edit: Option<BeforeFirstEdit>,
    pub requests: Vec<Recurring>,
    pub commands: Vec<Recurring>,
    pub inline_scripts: Vec<Recurring>,
    pub reads: Vec<Recurring>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolsReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<checkout::CheckoutFolders>,
    pub kinds: Vec<KindReport>,
}

pub fn nearest_rank(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn spread(mut values: Vec<f64>) -> Spread {
    values.sort_by(f64::total_cmp);
    Spread {
        median: nearest_rank(&values, 0.5),
        p90: nearest_rank(&values, 0.9),
    }
}

#[derive(Default)]
struct Tally {
    sessions: BTreeSet<Session>,
    calls: usize,
    example: String,
}

#[derive(Default)]
struct Tallies(BTreeMap<String, Tally>);

impl Tallies {
    fn count(&mut self, shape: String, session: Session, example: &str) {
        let tally = self.0.entry(shape).or_default();
        tally.sessions.insert(session);
        tally.calls += 1;
        if tally.example.is_empty() {
            tally.example = cut(example, EXAMPLE_CHARS);
        }
    }

    fn ranked(self, top: usize) -> Vec<Recurring> {
        let mut recurring: Vec<Recurring> = self
            .0
            .into_iter()
            .filter(|(_, tally)| tally.calls > 1)
            .map(|(shape, tally)| Recurring {
                shape,
                sessions: tally.sessions.len(),
                calls: tally.calls,
                example: tally.example,
            })
            .collect();
        recurring.sort_by(|a, b| {
            b.sessions
                .cmp(&a.sessions)
                .then(b.calls.cmp(&a.calls))
                .then(a.shape.cmp(&b.shape))
        });
        recurring.truncate(top);
        recurring
    }
}

pub(crate) fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        text.to_owned()
    } else {
        let mut cut: String = text.chars().take(chars.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

pub fn read_path(input: &str) -> Option<String> {
    if let Ok(whole) = serde_json::from_str::<Value>(input) {
        return whole["file_path"].as_str().map(String::from);
    }
    let from_path = cut_input_from(input, "file_path")?;
    let end = from_path.find('"').unwrap_or(from_path.len());
    Some(from_path[..end].to_owned())
}

pub fn grep_path(input: &str) -> Option<String> {
    if let Ok(whole) = serde_json::from_str::<Value>(input) {
        return whole["path"].as_str().map(String::from);
    }
    let (whole_path, _) = cut_input_from(input, "path")?.split_once('"')?;
    Some(whole_path.to_owned())
}

fn cut_input_from<'a>(input: &'a str, field: &str) -> Option<&'a str> {
    let (_, from_value) = input.split_once(&format!("\"{field}\":\""))?;
    Some(from_value)
}

pub fn relative(path: &str, workspace: Option<&Path>) -> String {
    let stripped = workspace
        .and_then(|workspace| Path::new(path).strip_prefix(workspace).ok())
        .map(|inside| inside.display().to_string())
        .unwrap_or_else(|| path.to_owned());
    stripped
        .strip_prefix("./")
        .map(String::from)
        .unwrap_or(stripped)
}

type SessionCalls<'a> = (Session, Vec<&'a LoggedCall>);

pub fn tools_report(sources: &Sources, kind: Option<&str>, top: usize) -> ToolsReport {
    let mut sessions: BTreeMap<Session, Vec<&LoggedCall>> = BTreeMap::new();
    let mut last: HashMap<SessionKey, (usize, i64)> = HashMap::new();
    let of_subagents = sources
        .subagents
        .iter()
        .flat_map(|subagent| &subagent.calls);
    for call in sources.calls.iter().chain(of_subagents) {
        let run = match last.get(&call.session) {
            Some((run, n)) if call.n > *n => *run,
            Some((run, _)) => run + 1,
            None => 0,
        };
        last.insert(call.session, (run, call.n));
        sessions
            .entry(Session {
                key: call.session,
                run,
            })
            .or_default()
            .push(call);
    }
    let mut by_kind: BTreeMap<(String, Step), Vec<SessionCalls<'_>>> = BTreeMap::new();
    for (session, calls) in sessions {
        let session_kind = sources.kind_of(session.key).to_owned();
        if kind.is_some_and(|wanted| wanted != session_kind) {
            continue;
        }
        let step = calls.first().map_or(Step::Session, |call| call.step);
        by_kind
            .entry((session_kind, step))
            .or_default()
            .push((session, calls));
    }
    ToolsReport {
        checkout: None,
        kinds: by_kind
            .into_iter()
            .map(|((kind, step), sessions)| kind_report(kind, step, &sessions, sources, top))
            .collect(),
    }
}

fn their_subagents(sessions: &[SessionCalls<'_>], sources: &Sources) -> Option<TheirSubagents> {
    let keys: BTreeSet<SessionKey> = sessions.iter().map(|(session, _)| session.key).collect();
    let theirs: Vec<&Subagent> = sources
        .subagents
        .iter()
        .filter(|subagent| keys.contains(&subagent.started_by))
        .collect();
    let mut calls_by_type: BTreeMap<String, usize> = BTreeMap::new();
    for subagent in &theirs {
        let agent_type = subagent.agent_type.as_deref().unwrap_or(UNKNOWN_KIND);
        *calls_by_type.entry(agent_type.to_owned()).or_default() += subagent.calls.len();
    }
    (!theirs.is_empty()).then(|| TheirSubagents {
        subagents: theirs.len(),
        calls: calls_by_type.values().sum(),
        calls_by_type,
    })
}

fn kind_report(
    kind: String,
    step: Step,
    sessions: &[SessionCalls<'_>],
    sources: &Sources,
    top: usize,
) -> KindReport {
    let calls: usize = sessions.iter().map(|(_, calls)| calls.len()).sum();
    let mut tools: BTreeMap<&str, usize> = BTreeMap::new();
    let mut before_calls = Vec::new();
    let mut before_shares = Vec::new();
    let mut without_edit = 0;
    let mut requests = Tallies::default();
    let check_tool = lane::served_name(lane::RUN_CHECK_TOOL);
    let job_tool = lane::served_name(lane::START_JOB_TOOL);
    let mut commands = Tallies::default();
    let mut scripts = Tallies::default();
    let mut reads = Tallies::default();
    for (session, session_calls) in sessions {
        let submit = sources
            .submit_commands
            .get(&session.key)
            .and_then(|logged| shell::SubmitCommand::as_logged(logged));
        let work: Vec<&LoggedCall> = session_calls
            .iter()
            .copied()
            .filter(|call| !call.submits(submit.as_ref()))
            .collect();
        let first_edit = work.iter().position(|call| call.edits(&sources.workspaces));
        if first_edit.is_none() {
            without_edit += 1;
        }
        let before = first_edit.unwrap_or(work.len());
        before_calls.push(before as f64);
        before_shares.push(if work.is_empty() {
            1.0
        } else {
            before as f64 / work.len() as f64
        });
        for call in session_calls {
            let workspace = call.directory(&sources.workspaces);
            *tools.entry(call.tool.as_str()).or_default() += 1;
            if call.tool == check_tool || call.tool == job_tool {
                let (tool, field) = if call.tool == check_tool {
                    (lane::RUN_CHECK_TOOL, "check")
                } else {
                    (lane::START_JOB_TOOL, "name")
                };
                if let Ok(args) = serde_json::from_str::<Value>(&call.input)
                    && let Some(name) = args[field].as_str()
                {
                    let shape = match args["target"].as_str() {
                        Some(target) => format!("{tool} {name} {target}"),
                        None => format!("{tool} {name}"),
                    };
                    requests.count(shape, *session, name);
                }
            }
            if call.tool == READ_TOOL
                && let Some(path) = read_path(&call.input)
            {
                let path = relative(&path, workspace);
                reads.count(path.clone(), *session, &path);
            }
            if call.tool != BASH_TOOL {
                continue;
            }
            for pipeline in shell::pipelines(&call.input) {
                if submit.as_ref().is_some_and(|submit| submit.runs(&pipeline)) {
                    continue;
                }
                let script = pipeline
                    .commands
                    .iter()
                    .find_map(shell::Simple::inline_script);
                match script {
                    Some(script) => scripts.count(
                        format!(
                            "{}: {}",
                            script.interpreter,
                            shell::normalize_code(&script.code, &script.interpreter)
                        ),
                        *session,
                        &call.input,
                    ),
                    None => commands.count(
                        pipeline
                            .commands
                            .iter()
                            .map(shell::Simple::shape)
                            .collect::<Vec<_>>()
                            .join(" | "),
                        *session,
                        &pipeline.text,
                    ),
                }
            }
            let besides_submit: Vec<shell::Pipeline> = shell::pipelines(&call.input)
                .into_iter()
                .filter(|pipeline| !submit.as_ref().is_some_and(|submit| submit.runs(pipeline)))
                .collect();
            for path in shell::everything_ran(&besides_submit, shell::Variables::new())
                .iter()
                .flat_map(shell::Ran::reads)
            {
                let path = relative(&path, workspace);
                reads.count(path.clone(), *session, &path);
            }
        }
    }
    let mut by_tool: Vec<ToolShare> = tools
        .into_iter()
        .map(|(tool, count)| ToolShare {
            tool: tool.to_owned(),
            calls: count,
            share: count as f64 / calls.max(1) as f64,
        })
        .collect();
    by_tool.sort_by(|a, b| b.calls.cmp(&a.calls).then(a.tool.cmp(&b.tool)));
    let mut calls_by_provider = BTreeMap::new();
    for (session, calls) in sessions {
        if let Some(provider) = sources.providers.get(&session.key) {
            *calls_by_provider.entry(provider.clone()).or_default() += calls.len();
        }
    }
    KindReport {
        calls_by_provider,
        kind,
        step,
        sessions: sessions.len(),
        calls,
        calls_per_session: spread(
            sessions
                .iter()
                .map(|(_, calls)| calls.len() as f64)
                .collect(),
        ),
        their_subagents: their_subagents(sessions, sources),
        by_tool,
        before_first_edit: (step == Step::Session).then(|| BeforeFirstEdit {
            calls: spread(before_calls),
            share: spread(before_shares),
            sessions_without_an_edit: without_edit,
        }),
        requests: requests.ranked(top),
        commands: commands.ranked(top),
        inline_scripts: scripts.ranked(top),
        reads: reads.ranked(top),
    }
}

pub const TOOL_EVENT: &str = "session.tool";
pub const SESSION_EVENT: &str = "session.ended";
pub const REVIEW_TOOL_EVENT: &str = "review.tool";
pub const REVIEW_EVENT: &str = "review.ended";
#[deprecated(note = "use OPERATOR_TOOL_EVENT")]
pub const OWNER_TOOL_EVENT: &str = OPERATOR_TOOL_EVENT;
pub const OPERATOR_TOOL_EVENT: &str = "owner_session.tool";
#[deprecated(note = "use OPERATOR_ENDED_EVENT")]
pub const OWNER_ENDED_EVENT: &str = OPERATOR_ENDED_EVENT;
pub const OPERATOR_ENDED_EVENT: &str = "owner_session.ended";

const SUBAGENT_FIELD: &str = "subagent";

fn made_by_a_subagent(row: &logdb::EventRow) -> bool {
    row.fields[SUBAGENT_FIELD].is_string()
}

fn integer(fields: &Value, name: &str) -> Option<i64> {
    match &fields[name] {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn text(fields: &Value, name: &str) -> String {
    match &fields[name] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

const LOGGED_BEFORE_THE_UNIT_RENAME: &str = "task";

pub fn session_of(fields: &Value) -> Option<SessionKey> {
    Some(SessionKey::OfUnit {
        unit: integer(fields, "unit").or_else(|| integer(fields, LOGGED_BEFORE_THE_UNIT_RENAME))?,
        attempt: integer(fields, "attempt")?,
        job: integer(fields, "job"),
    })
}

fn named(name: &str, since_micros: Option<i64>) -> logdb::Filter {
    logdb::Filter {
        name: Some(name.to_owned()),
        since_micros,
        limit: u32::MAX,
        ..logdb::Filter::default()
    }
}

pub fn load(
    reader: &logdb::Reader,
    state_attached: bool,
    state_dir: &Path,
    since_micros: Option<i64>,
) -> Result<Sources, logdb::Error> {
    let mut calls: Vec<LoggedCall> = Vec::new();
    let mut ends: Vec<LoggedEnd> = Vec::new();
    let mut workspaces: HashMap<SessionKey, PathBuf> = HashMap::new();
    let mut providers = HashMap::new();
    let mut submit_commands = HashMap::new();
    let mut of_subagents: Vec<(SessionKey, logdb::EventRow)> = Vec::new();
    for step in [Step::Session, Step::Review] {
        let (by_subagents, own): (Vec<_>, Vec<_>) = reader
            .events(&named(step.tool_event(), since_micros))?
            .into_iter()
            .partition(made_by_a_subagent);
        of_subagents.extend(
            by_subagents
                .into_iter()
                .filter_map(|row| Some((session_of(&row.fields)?, row))),
        );
        calls.extend(own.into_iter().filter_map(|row| {
            Some(LoggedCall {
                event: Some(row.id),
                at_micros: Some(row.at_micros),
                session: session_of(&row.fields)?,
                step,
                n: integer(&row.fields, "n")?,
                tool: text(&row.fields, "tool"),
                input: text(&row.fields, "input"),
                cwd: None,
            })
        }));
        for row in reader.events(&named(step.ended_event(), None))? {
            let Some(session) = session_of(&row.fields) else {
                continue;
            };
            let no_reviewer_ran = step == Step::Review && session.job().is_none();
            if !no_reviewer_ran {
                ends.push(LoggedEnd {
                    event: row.id,
                    at_micros: row.at_micros,
                    session,
                    step,
                    effect: integer(&row.fields, "effect"),
                    tool_calls: integer(&row.fields, "tool_calls")
                        .and_then(|calls| usize::try_from(calls).ok()),
                });
            }
            let provider = text(&row.fields, "provider");
            if !provider.is_empty() {
                providers.insert(session, provider);
            }
            let workspace = text(&row.fields, "workspace");
            if !workspace.is_empty() {
                workspaces.insert(session, PathBuf::from(workspace));
            }
            let submit = text(&row.fields, "submit");
            if !submit.is_empty() {
                submit_commands.insert(session, submit);
            }
        }
    }
    let sessions = calls.iter().map(|call| call.session);
    for session in sessions.chain(of_subagents.iter().map(|(started_by, _)| *started_by)) {
        let SessionKey::OfUnit { unit, attempt, .. } = session else {
            continue;
        };
        let Ok(attempt) = u32::try_from(attempt) else {
            continue;
        };
        workspaces
            .entry(session)
            .or_insert_with(|| lane::work_tree(state_dir, tracker::UnitId(unit), attempt));
    }
    let kinds = if state_attached {
        reader
            .query("SELECT id, kind FROM state.unit")?
            .rows
            .into_iter()
            .filter_map(|row| Some((row.first()?.as_i64()?, row.get(1)?.as_str()?.to_owned())))
            .collect()
    } else {
        HashMap::new()
    };
    let mut sources = Sources {
        providers,
        calls,
        subagents: Vec::new(),
        ends,
        kinds,
        workspaces,
        submit_commands,
    };
    for (started_by, row) in &of_subagents {
        sources.add_subagents_call(*started_by, row);
    }
    Ok(sources)
}

#[deprecated(note = "use add_operator_sessions")]
pub fn add_owner_sessions(
    sources: &mut Sources,
    reader: &logdb::Reader,
    since_micros: Option<i64>,
) -> Result<(), logdb::Error> {
    add_operator_sessions(sources, reader, since_micros)
}

pub fn add_operator_sessions(
    sources: &mut Sources,
    reader: &logdb::Reader,
    since_micros: Option<i64>,
) -> Result<(), logdb::Error> {
    let mut calls_by_holder: BTreeMap<String, Vec<logdb::EventRow>> = BTreeMap::new();
    for row in reader.events(&named(OPERATOR_TOOL_EVENT, since_micros))? {
        calls_by_holder
            .entry(text(&row.fields, "holder"))
            .or_default()
            .push(row);
    }
    let checkouts: HashMap<String, PathBuf> = reader
        .events(&named(OPERATOR_ENDED_EVENT, None))?
        .into_iter()
        .map(|row| {
            (
                text(&row.fields, "holder"),
                PathBuf::from(text(&row.fields, "workspace")),
            )
        })
        .collect();
    for (index, (holder, rows)) in calls_by_holder.into_iter().enumerate() {
        let session = SessionKey::OfOwner { holder: index };
        if let Some(checkout) = checkouts.get(&holder) {
            sources.workspaces.insert(session, checkout.clone());
        }
        let (by_subagents, own): (Vec<_>, Vec<_>) = rows.into_iter().partition(made_by_a_subagent);
        for row in &by_subagents {
            sources.add_subagents_call(session, row);
        }
        sources
            .calls
            .extend((0..).zip(own).map(|(n, row)| LoggedCall {
                event: Some(row.id),
                at_micros: Some(row.at_micros),
                session,
                step: Step::Session,
                n,
                tool: text(&row.fields, "tool"),
                input: text(&row.fields, "input"),
                cwd: None,
            }));
    }
    Ok(())
}

pub(crate) struct KeptFile {
    pub path: PathBuf,
    pub started_by: Option<String>,
    pub kept: lane::KeptTranscript,
}

impl KeptFile {
    pub(crate) fn session(&self) -> PathBuf {
        let of_its_folder = self
            .path
            .ancestors()
            .find(|above| {
                above
                    .file_name()
                    .is_some_and(|name| name == SUBAGENTS_FOLDER)
            })
            .and_then(Path::parent);
        match (of_its_folder, &self.started_by) {
            (Some(session), _) => session.to_path_buf(),
            (None, Some(session)) if self.kept.by_subagent => self.path.with_file_name(session),
            _ => self.path.with_extension(""),
        }
    }

    pub(crate) fn started_in<'c>(&self, cwd: &'c Path) -> Option<&'c Path> {
        cwd.ancestors().find(|folder| {
            let name = lane::project_dir_name(folder);
            let mut above = self.path.ancestors().skip(1);
            above.any(|above| above.file_name().is_some_and(|found| *found == *name))
        })
    }
}

pub(crate) fn kept_transcripts(
    folders: &[PathBuf],
    since_micros: Option<i64>,
) -> std::io::Result<Vec<KeptFile>> {
    let mut files = BTreeSet::new();
    for folder in folders {
        for file in lane::transcript_files(folder)? {
            files.insert(file.canonicalize().unwrap_or(file));
        }
    }
    let mut found = Vec::new();
    for path in files {
        let bytes = std::fs::read(&path).map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("cannot read the transcript {}: {error}", path.display()),
            )
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let mut kept = lane::parse_kept_transcript(&text);
        kept.calls.retain(|call| {
            since_micros.is_none_or(|since| call.at.is_some_and(|at| at.as_microsecond() >= since))
        });
        if !kept.calls.is_empty() {
            found.push(KeptFile {
                path,
                started_by: session_named_on_the_first_line(&text),
                kept,
            });
        }
    }
    Ok(found)
}

fn session_named_on_the_first_line(text: &str) -> Option<String> {
    let first: Value = serde_json::from_str(text.lines().next()?).ok()?;
    Some(first["sessionId"].as_str()?.to_owned())
}

pub fn load_transcripts(
    folders: &[PathBuf],
    since_micros: Option<i64>,
) -> std::io::Result<Sources> {
    let mut calls = Vec::new();
    for (file, KeptFile { kept, .. }) in kept_transcripts(folders, since_micros)?
        .into_iter()
        .enumerate()
    {
        let session = SessionKey::OfTranscript {
            file,
            by_subagent: kept.by_subagent,
        };
        calls.extend((1..).zip(kept.calls).map(|(n, kept)| LoggedCall {
            event: None,
            at_micros: kept.at.map(|at| at.as_microsecond()),
            session,
            step: Step::Session,
            n,
            input: kept.call.input_shown(),
            tool: kept.call.name,
            cwd: kept.cwd,
        }));
    }
    Ok(Sources {
        calls,
        ..Sources::default()
    })
}

fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

pub fn one_line(text: &str) -> String {
    cut(&text.replace('\n', " ⏎ "), SHOWN_CHARS)
}

fn recurring_table(title: &str, what: &str, recurring: &[Recurring], example: bool) -> String {
    if recurring.is_empty() {
        return format!("{title}: none recur");
    }
    let mut rows = vec![if example {
        vec![
            String::from("SESSIONS"),
            String::from("CALLS"),
            what.to_owned(),
            String::from("EXAMPLE"),
        ]
    } else {
        vec![
            String::from("SESSIONS"),
            String::from("CALLS"),
            what.to_owned(),
        ]
    }];
    for item in recurring {
        let mut row = vec![
            item.sessions.to_string(),
            item.calls.to_string(),
            one_line(&item.shape),
        ];
        if example {
            row.push(one_line(&item.example));
        }
        rows.push(row);
    }
    format!("{title}\n{}", table(&rows))
}

impl Render for ToolsReport {
    fn human(&self) -> String {
        let mut sections: Vec<String> = self
            .checkout
            .iter()
            .map(checkout::CheckoutFolders::human)
            .collect();
        if self.kinds.is_empty() {
            sections.push(String::from("no session logged a tool call"));
        }
        sections.extend(self.kinds.iter().map(KindReport::human));
        sections.join("\n\n")
    }
}

impl KindReport {
    fn human(&self) -> String {
        let mut tools = vec![vec![
            String::from("TOOL"),
            String::from("CALLS"),
            String::from("SHARE"),
        ]];
        for tool in &self.by_tool {
            tools.push(vec![
                tool.tool.clone(),
                tool.calls.to_string(),
                percent(tool.share),
            ]);
        }
        let (named, who) = match self.step {
            Step::Session => (format!("kind {}", self.kind), "session"),
            Step::Review => (format!("reviews of kind {}", self.kind), "review"),
        };
        let mut sections = vec![format!(
            "{named}: {} {who}s, {} tool calls, per {who} median {}, p90 {}",
            self.sessions,
            self.calls,
            number(self.calls_per_session.median),
            number(self.calls_per_session.p90)
        )];
        if let Some(theirs) = &self.their_subagents {
            let by_type: Vec<String> = theirs
                .calls_by_type
                .iter()
                .map(|(agent_type, calls)| format!("{agent_type} {calls}"))
                .collect();
            sections.push(format!(
                "beside these, their {} subagents made {} tool calls ({}), listed under kind {SUBAGENT_KIND}",
                theirs.subagents,
                theirs.calls,
                by_type.join(", ")
            ));
        }
        if !self.calls_by_provider.is_empty() {
            sections.push(
                self.calls_by_provider
                    .iter()
                    .map(|(provider, n)| format!("{provider} {n} calls"))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        if let Some(before) = &self.before_first_edit {
            sections.push(format!(
                "calls before the first edit: median {} ({} of the session), p90 {} ({}); sessions without an edit: {}",
                number(before.calls.median),
                percent(before.share.median),
                number(before.calls.p90),
                percent(before.share.p90),
                before.sessions_without_an_edit
            ));
        }
        sections.extend([
            table(&tools),
            recurring_table(
                "recurring check and job requests",
                "TOOL AND NAME",
                &self.requests,
                false,
            ),
            recurring_table("recurring commands", "SHAPE", &self.commands, true),
            recurring_table(
                "recurring inline scripts",
                "SHAPE",
                &self.inline_scripts,
                true,
            ),
            recurring_table("recurring reads", "PATH", &self.reads, false),
        ]);
        sections.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::nearest_rank;

    #[test]
    fn a_percentile_is_the_nearest_rank_so_it_is_always_a_value_seen() {
        assert_eq!(nearest_rank(&[], 0.5), 0.0);
        assert_eq!(nearest_rank(&[1.0, 2.0, 3.0, 4.0], 0.5), 2.0);
        assert_eq!(nearest_rank(&[1.0, 2.0, 3.0], 0.5), 2.0);
        assert_eq!(nearest_rank(&[1.0, 2.0, 3.0, 4.0], 0.9), 4.0);
        assert_eq!(nearest_rank(&[7.0], 0.9), 7.0);
    }

    #[test]
    fn a_read_path_comes_from_the_input_even_when_it_was_cut_short() {
        assert_eq!(
            super::read_path(r#"{"file_path":"/w/src/a.rs","limit":20}"#).as_deref(),
            Some("/w/src/a.rs")
        );
        assert_eq!(
            super::read_path(r#"{"file_path":"/w/src/a.rs","old_string":"unfinish"#).as_deref(),
            Some("/w/src/a.rs")
        );
        assert_eq!(
            super::relative("/w/t1/src/a.rs", Some(std::path::Path::new("/w/t1"))),
            "src/a.rs"
        );
        assert_eq!(super::relative("./src/a.rs", None), "src/a.rs");
    }

    #[test]
    fn a_grep_path_comes_from_a_cut_input_only_when_the_path_itself_is_whole() {
        for (input, path) in [
            (r#"{"pattern":"a","path":"/w/jobs"}"#, Some("/w/jobs")),
            (r#"{"path":"/w/jobs","pattern":"a|b"#, Some("/w/jobs")),
            (r#"{"pattern":"a","path":"/w/jobs"#, None),
            (r#"{"pattern":"\"path\":\"/w/jobs\""#, None),
            (r#"{"pattern":"a|b"#, None),
            (r#"{"pattern":"a"}"#, None),
        ] {
            assert_eq!(super::grep_path(input).as_deref(), path, "{input}");
        }
    }

    #[test]
    fn a_session_logged_before_units_were_called_units_is_still_counted() {
        let logged = serde_json::json!({"task": 3, "attempt": 1, "job": 7});
        let session = super::session_of(&logged).unwrap();
        assert_eq!(
            (session.unit(), session.attempt(), session.job()),
            (Some(3), Some(1), Some(7))
        );
    }

    #[test]
    fn an_input_is_cut_at_the_limit_of_its_tool_and_of_the_build_that_logged_it() {
        let reached = |tool: &str, job, chars| {
            super::LoggedCall {
                event: Some(1),
                at_micros: Some(0),
                session: super::SessionKey::OfUnit {
                    unit: 1,
                    attempt: 1,
                    job,
                },
                step: super::Step::Session,
                n: 0,
                tool: tool.to_owned(),
                input: "é".repeat(chars),
                cwd: None,
            }
            .input_reached_limit()
        };
        assert!(reached("Bash", Some(7), lane::BASH_COMMAND_CHARS));
        assert!(!reached("Bash", Some(7), lane::TOOL_INPUT_CHARS));
        assert!(reached("Bash", None, lane::BASH_COMMAND_CHARS));
        assert!(reached("Bash", None, lane::TOOL_INPUT_CHARS));
        assert!(reached("Read", Some(7), lane::TOOL_INPUT_CHARS));
        assert!(!reached("Read", Some(7), lane::TOOL_INPUT_CHARS - 1));
    }
}
