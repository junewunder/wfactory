use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{OpenedTranscripts, Sessions, Threads, What};
use jiff::Timestamp;
use logdb::Reader;
use serde::Serialize;
use serde_json::{Value, json};
use wf::guard::CheckoutsThen;
use wf::hook::{App, Call, Event, Moment, Step};
use wf::report::checkout::folders_of;
use wf::report::{BASH_TOOL, EDIT_TOOLS, LoggedCall, SessionKey, Sources, read_path};
use wf::{Hand, UnitId};

use crate::git::{Git, fields, path_of};

const APP: App = App::ClaudeCode;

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
    pub at: Option<Timestamp>,
}

pub struct PastSession {
    pub id: String,
    pub of: Of,
    pub calls: Vec<PastCall>,
    pub cut_short: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotRead {
    pub broken_lines: u64,
    pub forgotten_sessions: usize,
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
        let sources = wf::report::load(&reader, false, state_dir, None)?;
        Ok(Logged { reader, sources })
    }
}

pub fn each_session(
    hand: &Hand<'_, ()>,
    logged: &Logged,
    mut take: impl FnMut(PastSession),
) -> anyhow::Result<NotRead> {
    let sessions = Sessions::find(hand, &[])?;
    let opened = sessions.opened(None)?;
    let mut not_read = NotRead {
        broken_lines: 0,
        forgotten_sessions: sessions.left_out_on_request(),
    };
    let mut copied = HashSet::new();
    for found in &opened {
        let (session, broken_lines) = read(found, &mut copied)?;
        not_read.broken_lines += broken_lines;
        take(session);
    }
    let from_transcripts: HashSet<&str> =
        opened.iter().map(|found| found.session.as_str()).collect();
    in_the_log(hand.state_dir(), logged, |id| {
        from_transcripts.contains(id) || sessions.forgotten_since(id).is_some()
    })?
    .into_iter()
    .for_each(take);
    Ok(not_read)
}

pub fn checkouts_then(hand: &Hand<'_, ()>, logged: &Logged) -> anyhow::Result<CheckoutsThen> {
    let root = hand.root()?;
    let added = Git::new(
        root,
        &[
            "log",
            "--all",
            "--no-renames",
            "--diff-filter=A",
            "--format=",
            "--name-only",
            "-z",
        ],
    )
    .bytes()?;
    let of_units = logged.sources.workspaces.values().cloned();
    Ok(CheckoutsThen::new(
        listed_today(hand, root)?.into_iter().chain(of_units),
        fields(&added).map(path_of),
    ))
}

fn listed_today(hand: &Hand<'_, ()>, root: &Path) -> anyhow::Result<Vec<PathBuf>> {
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

fn read(
    found: &OpenedTranscripts,
    copied: &mut HashSet<String>,
) -> anyhow::Result<(PastSession, u64)> {
    let mut calls: Vec<PastCall> = Vec::new();
    let mut broken_lines = 0;
    for path in found.files() {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let subagent = (path != found.own).then(|| {
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
        broken_lines += facts::read(lines, |event| match event.what {
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => {
                if let Some(id) = &id {
                    if !copied.insert(id.clone()) {
                        return;
                    }
                    by_id.insert(id.clone(), calls.len());
                }
                calls.push(PastCall {
                    asked_as: vec![Event {
                        app: APP,
                        session: found.session.clone(),
                        subagent: subagent.clone(),
                        folder: cwd.or(event.folder).unwrap_or_default(),
                        step: None,
                        permission_mode: None,
                        moment: Moment::BeforeTool(Call { id, tool, input }),
                    }],
                    end: End::NotRecorded,
                    at: Some(event.at),
                });
            }
            What::Result {
                call: Some(call),
                failed,
                left_running,
                ..
            } => {
                if let Some(made) = by_id.get(&call).and_then(|at| calls.get_mut(*at)) {
                    made.end = match (failed, left_running) {
                        (true, _) => End::Failed,
                        (false, None) => End::Succeeded,
                        (false, Some(_)) => End::NotRecorded,
                    };
                }
            }
            _ => {}
        })
        .with_context(cannot_read)?;
    }
    let session = PastSession {
        id: found.session.clone(),
        of: Of::SomeoneOpened,
        calls,
        cut_short: 0,
    };
    Ok((session, broken_lines))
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
        let session = sessions.entry(id.clone()).or_insert_with(|| PastSession {
            id: id.clone(),
            of: Of::ALane,
            calls: Vec::new(),
            cut_short: 0,
        });
        let Some(calls) = calls_of(logged) else {
            session.cut_short += 1;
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
            at: logged
                .at_micros
                .and_then(|micros| Timestamp::from_microsecond(micros).ok()),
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
