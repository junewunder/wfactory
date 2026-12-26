use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::{ALL_NEEDED, CheckAnswer, RUN_CHECK_TOOL, check_asked_for, served_name};
use logdb::Reader;
use serde::Serialize;
use serde_json::{Value, json};
use wf::first_look::WorkTree;
use wf::guard::{CheckoutsThen, HOOK_LAUNCHER};
use wf::hook::{App, Call, Event, Moment, Step};
use wf::report::checkout::folders_of;
use wf::report::{self, BASH_TOOL, EDIT_TOOLS, LoggedCall, SessionKey, Sources, read_path};
use wf::{Hand, UnitId};

use crate::event::What;
use crate::kept::Threads;
use crate::line::Sender;
use crate::read::read;
use crate::sessions::{OpenedTranscripts, Sessions};

const EVERY_FILE_EVER_ADDED: [&str; 7] = [
    "log",
    "--all",
    "--no-renames",
    "--diff-filter=A",
    "--format=",
    "--name-only",
    "-z",
];
const APP: App = App::ClaudeCode;
const ASKS_WF_ITSELF: &str = " hook claude-code";

const SESSIONS_OF_JOBS: &str = "
SELECT json_extract(fields, '$.job'), json_extract(fields, '$.session') FROM event
WHERE name IN ('session.ended', 'review.ended')
  AND json_extract(fields, '$.job') IS NOT NULL AND json_extract(fields, '$.session') IS NOT NULL";

const TOLD_OF_CALLS: &str = "
SELECT id, json_extract(fields, '$.session'), json_extract(fields, '$.thread'),
  json_extract(fields, '$.refused')
FROM event
WHERE name IN ('session.tool', 'review.tool')
  AND COALESCE(json_extract(fields, '$.session'), json_extract(fields, '$.thread'),
    json_extract(fields, '$.refused')) IS NOT NULL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Succeeded,
    Failed,
    NotRecorded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Of {
    SomeoneOpened,
    ALane,
    AReviewer,
}

pub enum Known<'a> {
    Command(&'a str),
    Edited(Vec<&'a Path>),
}

pub fn known(event: &Event) -> Option<Known<'_>> {
    let Moment::BeforeTool(call) = &event.moment else {
        return None;
    };
    let app = event.app;
    app.shell_command(call).map(Known::Command).or_else(|| {
        let files = app.edited_files(call);
        (!files.is_empty()).then_some(Known::Edited(files))
    })
}

pub struct PastCall {
    pub asked_as: Vec<Event>,
    pub end: End,
    pub was_refused: bool,
    pub checks_passed: Vec<String>,
    pub at: Option<Timestamp>,
    pub answered_at: Option<Timestamp>,
    pub wfs_hook_took: Option<SignedDuration>,
}

impl PastCall {
    pub(crate) fn asked(&self) -> Option<(&Event, &Call)> {
        let event = self.asked_as.first()?;
        match &event.moment {
            Moment::BeforeTool(call) => Some((event, call)),
            _ => None,
        }
    }
}

pub struct PastRequest {
    pub typed: String,
    pub calls_before: usize,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutShort {
    Command,
    Edit,
    RefusedAnyway,
}

pub struct PastSession {
    pub id: String,
    pub of: Of,
    pub calls: Vec<PastCall>,
    pub requests: Vec<PastRequest>,
    pub cut_short: Vec<CutShort>,
    pub broken_lines: u64,
    pub not_read: Option<anyhow::Error>,
}

impl PastSession {
    fn new(id: String, of: Of) -> PastSession {
        PastSession {
            id,
            of,
            calls: Vec::new(),
            requests: Vec::new(),
            cut_short: Vec::new(),
            broken_lines: 0,
            not_read: None,
        }
    }

    pub fn goes_on_since(&self, since: Timestamp) -> bool {
        let calls = self.calls.iter().filter_map(|call| call.at);
        let requests = self.requests.iter().map(|request| request.at);
        calls.chain(requests).max().is_none_or(|last| last >= since)
    }
}

pub struct Logged {
    reader: Reader,
    sources: Sources,
}

impl Logged {
    pub fn read(state_dir: &Path) -> anyhow::Result<Logged> {
        let log = wf::log_path(state_dir);
        let reader = Reader::open(&log, None)
            .with_context(|| format!("cannot read the log at {}", log.display()))?;
        let sources = report::load(&reader, false, state_dir, None)?;
        Ok(Logged { reader, sources })
    }
}

pub fn each_session<S>(
    hand: &Hand<'_, S>,
    logged: &Logged,
    since: Option<Timestamp>,
    mut take: impl FnMut(PastSession) -> anyhow::Result<()>,
) -> anyhow::Result<usize> {
    let sessions = Sessions::find(hand, &[])?;
    let opened = sessions.opened(since)?;
    let is_asked_for =
        |session: &PastSession| since.is_none_or(|since| session.goes_on_since(since));
    let mut copied = Copied::default();
    for found in &opened {
        let session = in_transcripts(found, Of::SomeoneOpened, &mut copied);
        if is_asked_for(&session) {
            take(session)?;
        }
    }
    let from_transcripts: HashSet<&str> =
        opened.iter().map(|found| found.session.as_str()).collect();
    in_the_log(hand.state_dir(), logged, |id| {
        from_transcripts.contains(id) || sessions.forgotten_since(id).is_some()
    })?
    .into_iter()
    .filter(is_asked_for)
    .try_for_each(take)?;
    Ok(sessions.left_out_on_request())
}

pub fn checkouts_then<S>(hand: &Hand<'_, S>, logged: &Logged) -> anyhow::Result<CheckoutsThen> {
    let root = hand.root()?;
    let tree = WorkTree::around(root)
        .with_context(|| format!("{} is in no git checkout", root.display()))?;
    let added = tree.git(&EVERY_FILE_EVER_ADDED, None, None)?;
    let of_units = logged.sources.workspaces.values().cloned();
    Ok(CheckoutsThen::new(
        listed_today(hand, root)?.into_iter().chain(of_units),
        added
            .split(|byte| *byte == 0)
            .filter(|file| !file.is_empty())
            .map(|file| PathBuf::from(OsStr::from_bytes(file))),
    ))
}

fn listed_today<S>(hand: &Hand<'_, S>, root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let Some(projects) = lane::default_projects_dir() else {
        return Ok(vec![root.to_path_buf()]);
    };
    let found = folders_of(root, Some(hand.state_dir()), &projects)?;
    let with_transcripts = found.read.into_iter().map(|read| read.worktree);
    Ok(with_transcripts
        .chain(found.worktrees_without_transcripts)
        .chain(found.worktrees_in_the_state_dir)
        .map(PathBuf::from)
        .chain([root.to_path_buf()])
        .collect())
}

pub struct Transcripts {
    sessions: Sessions,
}

impl Transcripts {
    pub fn find<S>(hand: &Hand<'_, S>) -> anyhow::Result<Transcripts> {
        Transcripts::find_also_in(hand, &[])
    }

    pub(crate) fn find_also_in<S>(
        hand: &Hand<'_, S>,
        folders: &[PathBuf],
    ) -> anyhow::Result<Transcripts> {
        Ok(Transcripts {
            sessions: Sessions::find(hand, folders)?,
        })
    }

    pub(crate) fn recorded_checkouts(&self) -> CheckoutsThen {
        self.sessions.recorded_checkouts()
    }

    pub(crate) fn that_wf_started(&self) -> impl Iterator<Item = (&str, Timestamp)> {
        self.sessions.that_wf_started()
    }

    pub(crate) fn forgotten(&self, session: &str) -> bool {
        self.sessions.forgotten_since(session).is_some()
    }

    pub fn each_of(
        &self,
        wanted: &BTreeSet<&str>,
        mut take: impl FnMut(PastSession) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        for found in self.sessions.transcripts_of(wanted)? {
            let of = self.sessions.whose(&found.session);
            take(in_transcripts(&found, of, &mut Copied::default()))?;
        }
        Ok(())
    }

    pub fn each_that_ended_before(
        &self,
        end: Timestamp,
        mut take: impl FnMut(PastSession) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut copied = Copied::default();
        for found in self.sessions.found(|_| true)? {
            if began(&found.own).is_some_and(|began| began >= end) {
                continue;
            }
            let of = self.sessions.whose(&found.session);
            let session = in_transcripts(&found, of, &mut copied);
            if !session.goes_on_since(end) {
                take(session)?;
            }
        }
        Ok(())
    }
}

fn began(transcript: &Path) -> Option<Timestamp> {
    BufReader::new(File::open(transcript).ok()?)
        .split(b'\n')
        .map_while(Result::ok)
        .find_map(|line| {
            let line: Value = serde_json::from_slice(&line).ok()?;
            line["timestamp"].as_str()?.parse().ok()
        })
}

fn checks_passed(asked_as: &[Event], said: &str) -> Vec<String> {
    let asked = asked_as.iter().find_map(|event| match &event.moment {
        Moment::BeforeTool(call) if call.tool == served_name(RUN_CHECK_TOOL) => {
            Some(check_asked_for(&call.input))
        }
        _ => None,
    });
    let answers = match asked.as_deref() {
        None => Vec::new(),
        Some(ALL_NEEDED) => CheckAnswer::each_in_words(said),
        Some(check) => vec![(check, said)],
    };
    let passed = |answer: &str| {
        matches!(
            CheckAnswer::in_words(answer),
            Some(CheckAnswer::Passed | CheckAnswer::AlreadyPassed)
        )
    };
    answers
        .into_iter()
        .filter(|(_, answer)| passed(answer))
        .map(|(check, _)| check.to_owned())
        .collect()
}

#[derive(Default)]
struct Copied {
    calls: HashSet<String>,
    requests: HashSet<(Timestamp, String)>,
}

fn in_transcripts(found: &OpenedTranscripts, of: Of, copied: &mut Copied) -> PastSession {
    let mut session = PastSession::new(found.session.clone(), of);
    for path in found.files() {
        let subagent = (path != found.own).then(|| {
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        match add_transcript(path, subagent.as_deref(), &mut session, copied) {
            Ok(broken_lines) => session.broken_lines += broken_lines,
            Err(error) => {
                let error = error.context(format!("cannot read the transcript {}", path.display()));
                session.not_read.get_or_insert(error);
            }
        }
    }
    if of != Of::SomeoneOpened {
        session.requests.clear();
    }
    session
}

fn add_transcript(
    path: &Path,
    subagent: Option<&str>,
    session: &mut PastSession,
    copied: &mut Copied,
) -> anyhow::Result<u64> {
    let PastSession {
        id: of_the_session,
        calls,
        requests,
        ..
    } = session;
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let lines = BufReader::new(File::open(path)?);
    Ok(read(lines, |event| match event.what {
        What::Message {
            from: Sender::Person,
            text,
        } if subagent.is_none() => {
            if copied.requests.insert((event.at, text.clone())) {
                requests.push(PastRequest {
                    typed: text,
                    calls_before: calls.len(),
                    at: event.at,
                });
            }
        }
        What::Call {
            id,
            tool,
            input,
            cwd,
        } => {
            if let Some(id) = &id {
                if !copied.calls.insert(id.clone()) {
                    return;
                }
                by_id.insert(id.clone(), calls.len());
            }
            calls.push(PastCall {
                asked_as: vec![Event {
                    app: APP,
                    session: of_the_session.clone(),
                    subagent: subagent.map(str::to_owned),
                    folder: cwd.or(event.folder).unwrap_or_default(),
                    step: None,
                    permission_mode: None,
                    moment: Moment::BeforeTool(Call { id, tool, input }),
                }],
                end: End::NotRecorded,
                was_refused: false,
                checks_passed: Vec::new(),
                at: Some(event.at),
                answered_at: None,
                wfs_hook_took: None,
            });
        }
        What::Result {
            call: Some(call),
            failed,
            refused,
            left_running,
            said,
            ..
        } => {
            if let Some(made) = by_id.get(&call).and_then(|at| calls.get_mut(*at)) {
                if !failed {
                    made.checks_passed = checks_passed(&made.asked_as, &said);
                }
                made.was_refused = refused;
                made.answered_at = left_running.is_none().then_some(event.at);
                made.end = match (failed, left_running) {
                    (true, _) => End::Failed,
                    (false, None) => End::Succeeded,
                    (false, Some(_)) => End::NotRecorded,
                };
            }
        }
        What::HookAnswered {
            call: Some(call),
            command,
            took,
        } if is_wfs_own(&command) => {
            if let Some(made) = by_id.get(&call).and_then(|at| calls.get_mut(*at)) {
                made.wfs_hook_took = Some(took);
            }
        }
        _ => {}
    })?)
}

fn is_wfs_own(command: &str) -> bool {
    let by_the_launcher = command
        .split_once(HOOK_LAUNCHER)
        .is_some_and(|(_, given)| given.trim_start_matches(['"', '\'']).starts_with(" claude"));
    by_the_launcher || command.contains(ASKS_WF_ITSELF)
}

#[derive(Default)]
struct Told {
    session: Option<String>,
    thread: Option<String>,
    refused: bool,
}

fn in_the_log(
    state_dir: &Path,
    Logged { reader, sources }: &Logged,
    leaves_out: impl Fn(&str) -> bool,
) -> anyhow::Result<Vec<PastSession>> {
    let of_jobs = sessions_of_jobs(reader)?;
    let mut told = told_of_calls(reader)?;
    let threads = Threads::read(state_dir)?;
    let effects: HashMap<SessionKey, i64> = sources
        .ends
        .iter()
        .filter_map(|end| Some((end.session, end.effect?)))
        .collect();
    let mut sessions: BTreeMap<String, PastSession> = BTreeMap::new();
    for logged in &sources.calls {
        let SessionKey::OfUnit { unit, attempt, job } = logged.session else {
            continue;
        };
        let told = logged
            .event
            .and_then(|event| told.remove(&event))
            .unwrap_or_default();
        let may_be = match (job, told.session, told.thread) {
            (Some(job), ..) => of_jobs.get(&job).cloned().into_iter().collect(),
            (None, Some(session), _) => vec![session],
            (None, None, Some(thread)) => {
                let mut ids = threads.sessions_of(&thread);
                ids.push(thread);
                ids
            }
            (None, None, None) => Vec::new(),
        };
        if may_be.iter().any(|id| leaves_out(id)) {
            continue;
        }
        let id = may_be.into_iter().next().unwrap_or_else(|| {
            let job = job.map(|job| format!(" job {job}")).unwrap_or_default();
            format!("unit {unit} attempt {attempt}{job}")
        });
        let session = sessions
            .entry(id.clone())
            .or_insert_with(|| PastSession::new(id.clone(), Of::AReviewer));
        if logged.step == report::Step::Session {
            session.of = Of::ALane;
        }
        let Some(calls) = calls_of(logged) else {
            session.cut_short.push(if told.refused {
                CutShort::RefusedAnyway
            } else if logged.tool == BASH_TOOL {
                CutShort::Command
            } else {
                CutShort::Edit
            });
            continue;
        };
        let step = u32::try_from(attempt).ok().map(|attempt| Step {
            unit: UnitId(unit),
            attempt,
            effect: effects.get(&logged.session).copied().unwrap_or_default(),
        });
        session.calls.push(PastCall {
            asked_as: calls
                .into_iter()
                .map(|call| Event {
                    app: APP,
                    session: id.clone(),
                    subagent: None,
                    folder: folder_of(logged, sources),
                    step,
                    permission_mode: None,
                    moment: Moment::BeforeTool(call),
                })
                .collect(),
            end: if told.refused {
                End::Failed
            } else {
                End::NotRecorded
            },
            was_refused: told.refused,
            checks_passed: Vec::new(),
            at: logged
                .at_micros
                .and_then(|micros| Timestamp::from_microsecond(micros).ok()),
            answered_at: None,
            wfs_hook_took: None,
        });
    }
    Ok(sessions.into_values().collect())
}

fn folder_of(logged: &LoggedCall, sources: &Sources) -> PathBuf {
    logged
        .directory(&sources.workspaces)
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn sessions_of_jobs(reader: &Reader) -> anyhow::Result<HashMap<i64, String>> {
    Ok(reader
        .query(SESSIONS_OF_JOBS)?
        .rows
        .iter()
        .filter_map(|row| Some((row.first()?.as_i64()?, row.get(1)?.as_str()?.to_owned())))
        .collect())
}

fn told_of_calls(reader: &Reader) -> anyhow::Result<HashMap<i64, Told>> {
    let text = |row: &[Value], at: usize| Some(row.get(at)?.as_str()?.to_owned());
    Ok(reader
        .query(TOLD_OF_CALLS)?
        .rows
        .iter()
        .filter_map(|row| {
            let told = Told {
                session: text(row, 1),
                thread: text(row, 2),
                refused: text(row, 3).is_some(),
            };
            Some((row.first()?.as_i64()?, told))
        })
        .collect())
}

fn calls_of(logged: &LoggedCall) -> Option<Vec<Call>> {
    let call = |input: Value| Call {
        id: None,
        tool: logged.tool.clone(),
        input,
    };
    let edit_of = |path: &str| call(json!({ "file_path": path }));
    if logged.tool == BASH_TOOL {
        return (!logged.input_reached_limit())
            .then(|| vec![call(json!({ "command": logged.input }))]);
    }
    let is_an_edit = EDIT_TOOLS.contains(&logged.tool.as_str());
    match serde_json::from_str::<Value>(&logged.input) {
        Ok(Value::Array(changes)) if is_an_edit => Some(
            changes
                .iter()
                .filter_map(|change| change["path"].as_str())
                .map(edit_of)
                .collect(),
        ),
        Ok(whole) => Some(vec![call(whole)]),
        Err(_) if is_an_edit => read_path(&logged.input)
            .filter(|path| logged.input.contains(&format!("{path}\"")))
            .map(|path| vec![edit_of(&path)]),
        Err(_) => Some(vec![call(Value::Null)]),
    }
}
