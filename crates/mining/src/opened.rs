use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use anyhow::Context;
use facts::{Event, OpenedTranscripts, Threads, What};
use jiff::Timestamp;
use lane::ToolCall;
use secrets::Secrets;
use serde::Serialize;
use serde_json::Value;
use wf::report::{LoggedCall, SessionKey, Step};

use crate::calls::{Call, Session, SessionCalls, StateLog, call_of};
use crate::detectors::DETECTORS;

const MOST_READERS: usize = 4;
const RESULT_END_CHARS: usize = 1000;
const LEFT_OUT: &str = "\n[...]\n";

const TAKEN_BY_AN_OPENED_SESSION: &str = "
SELECT id, at, json_extract(fields, '$.session'), json_extract(fields, '$.thread')
FROM event
WHERE name IN ('session.tool', 'session.ended') AND json_extract(fields, '$.job') IS NULL
  AND COALESCE(json_extract(fields, '$.session'), json_extract(fields, '$.thread')) IS NOT NULL";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Picked {
    Lanes,
    Opened,
    #[default]
    Both,
}

impl Picked {
    pub const ALL: [Picked; 3] = [Picked::Both, Picked::Lanes, Picked::Opened];

    pub fn as_str(self) -> &'static str {
        match self {
            Picked::Lanes => "lanes",
            Picked::Opened => "opened",
            Picked::Both => "both",
        }
    }
}

impl fmt::Display for Picked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult {
    pub failed: bool,
    pub refused: bool,
    pub exit: Option<i32>,
    pub said: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub id: String,
    pub units: BTreeSet<i64>,
    trees: Vec<PathBuf>,
}

impl Opened {
    pub(crate) fn in_its_tree(&self, path: &str, from: &Path) -> String {
        if path.starts_with('~') || path.starts_with('$') {
            return path.to_owned();
        }
        let whole = crate::jobs_directory::resolved(&from.join(path));
        self.trees
            .iter()
            .filter_map(|tree| whole.strip_prefix(tree).ok())
            .min_by_key(|inside| inside.as_os_str().len())
            .unwrap_or(&whole)
            .display()
            .to_string()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct InGroup {
    pub sessions: usize,
    pub sessions_judged: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ByGroup {
    pub lanes: InGroup,
    pub opened: InGroup,
}

impl InGroup {
    pub(crate) fn human(self) -> String {
        format!("{} of {}", self.sessions, self.sessions_judged)
    }
}

impl ByGroup {
    pub(crate) fn human(self) -> String {
        format!(
            "in sessions of lanes: {} judged, in sessions someone opened: {} judged",
            self.lanes.human(),
            self.opened.human()
        )
    }
}

pub(crate) struct Groups<'a> {
    opened: &'a HashMap<Session, Opened>,
    examined: ByGroup,
}

impl<'a> Groups<'a> {
    pub fn of(
        picked: Picked,
        opened: &'a HashMap<Session, Opened>,
        examined: impl Iterator<Item = Session>,
    ) -> Option<Groups<'a>> {
        if picked != Picked::Both {
            return None;
        }
        let mut groups = Groups {
            opened,
            examined: ByGroup::default(),
        };
        for session in examined {
            groups.examined.of_mut(opened, session).sessions_judged += 1;
        }
        Some(groups)
    }

    pub fn count<'s>(
        &self,
        with_it: impl Iterator<Item = &'s Session>,
        not_judged: impl Iterator<Item = &'s Session>,
    ) -> ByGroup {
        let mut counted = self.examined;
        for session in with_it {
            counted.of_mut(self.opened, *session).sessions += 1;
        }
        for session in not_judged {
            counted.of_mut(self.opened, *session).sessions_judged -= 1;
        }
        counted
    }
}

impl ByGroup {
    fn of_mut(&mut self, opened: &HashMap<Session, Opened>, session: Session) -> &mut InGroup {
        if opened.contains_key(&session) {
            &mut self.opened
        } else {
            &mut self.lanes
        }
    }
}

struct Transcript {
    first_at_micros: i64,
    session: SessionCalls,
    started_in: Option<PathBuf>,
    about: Opened,
}

struct Made {
    at: Timestamp,
    agent: usize,
    tool: String,
    input: Value,
    cwd: Option<PathBuf>,
    result: Option<CallResult>,
}

#[derive(Default)]
struct Reading {
    first: Option<Timestamp>,
    last: Option<Timestamp>,
    broken_lines: u64,
    calls: Vec<Made>,
    by_id: HashMap<String, usize>,
}

impl Reading {
    fn take(&mut self, file: usize, event: Event) {
        self.first = Some(self.first.map_or(event.at, |first| first.min(event.at)));
        self.last = self.last.max(Some(event.at));
        match event.what {
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => {
                if let Some(id) = id {
                    self.by_id.insert(id, self.calls.len());
                }
                let beside_the_session = file == 0 && event.by_subagent;
                self.calls.push(Made {
                    at: event.at,
                    agent: 2 * file + usize::from(beside_the_session),
                    tool,
                    input,
                    cwd,
                    result: None,
                });
            }
            What::Result {
                call,
                failed,
                refused,
                exit,
                said,
            } => {
                let made = call
                    .and_then(|call| self.by_id.get(&call))
                    .and_then(|at| self.calls.get_mut(*at));
                if let Some(made) = made {
                    made.result = Some(CallResult {
                        failed,
                        refused,
                        exit,
                        said,
                    });
                }
            }
            What::Message { .. }
            | What::Answer { .. }
            | What::Tokens { .. }
            | What::Compaction
            | What::Interruption
            | What::ProviderError => {}
        }
    }
}

#[derive(Default)]
struct SecretsNear(Mutex<HashMap<PathBuf, Arc<Secrets>>>);

impl SecretsNear {
    fn of(&self, place: Option<&Path>) -> Arc<Secrets> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let near = || Arc::new(lane::secrets_near(place.filter(|place| place.is_dir())));
        known
            .entry(place.map(Path::to_path_buf).unwrap_or_default())
            .or_insert_with(near)
            .clone()
    }
}

fn read(
    at: usize,
    found: &OpenedTranscripts,
    near: &SecretsNear,
) -> anyhow::Result<Option<Transcript>> {
    let mut reading = Reading::default();
    for (file, path) in found.files().enumerate() {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
        reading.broken_lines +=
            facts::read(lines, |event| reading.take(file, event)).with_context(cannot_read)?;
    }
    let Some((first, last)) = reading.first.zip(reading.last) else {
        return Ok(None);
    };
    let started_in = reading.calls.iter().find_map(|made| made.cwd.clone());
    let secrets = near.of(started_in.as_deref());
    let mut calls = reading.calls;
    calls.sort_by_key(|made| made.at);
    let session = Session {
        key: SessionKey::OfTranscript {
            file: at,
            by_subagent: false,
        },
        step: Step::Session,
        run: 0,
    };
    Ok(Some(Transcript {
        first_at_micros: first.as_microsecond(),
        session: SessionCalls {
            session,
            effect: None,
            ended_by: None,
            last_at_micros: last.as_microsecond(),
            calls_ran: (reading.broken_lines == 0).then_some(calls.len()),
            calls: (0..)
                .zip(calls)
                .map(|(n, made)| made.into_call(session, n, &secrets))
                .collect(),
        },
        about: Opened {
            id: found.session.clone(),
            units: BTreeSet::new(),
            trees: started_in.iter().cloned().collect(),
        },
        started_in,
    }))
}

fn a_detector_reads(tool: &str) -> bool {
    DETECTORS.iter().any(|detector| (detector.reads_tool)(tool))
}

fn ends_of(said: &str) -> String {
    let chars = said.chars().count();
    if chars <= 2 * RESULT_END_CHARS {
        return said.to_owned();
    }
    let start = said.chars().take(RESULT_END_CHARS);
    let end = said.chars().skip(chars - RESULT_END_CHARS);
    start.chain(LEFT_OUT.chars()).chain(end).collect()
}

impl Made {
    fn into_call(self, session: Session, n: i64, secrets: &Secrets) -> Call {
        let mut call = ToolCall::made(self.tool, &self.input);
        call.input = call.input_hiding(secrets);
        let whole = a_detector_reads(&call.name);
        let logged = LoggedCall {
            event: None,
            at_micros: Some(self.at.as_microsecond()),
            session: session.key,
            step: session.step,
            n,
            input: if whole {
                call.input
            } else {
                call.input_shown()
            },
            tool: call.name,
            cwd: self.cwd,
        };
        Call {
            input_was_cut: false,
            agent: self.agent,
            result: self.result.map(|result| CallResult {
                said: ends_of(&secrets.hide(&result.said)),
                ..result
            }),
            ..call_of(session, &logged, None)
        }
    }
}

fn read_all(found: &[OpenedTranscripts]) -> anyhow::Result<Vec<Transcript>> {
    let readers = thread::available_parallelism().map_or(1, usize::from);
    let near = SecretsNear::default();
    let next = AtomicUsize::new(0);
    let read_some = || {
        let mut some = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(one) = found.get(at) else {
                return Ok(some);
            };
            some.extend(read(at, one, &near)?);
        }
    };
    let every: Vec<anyhow::Result<Vec<Transcript>>> = thread::scope(|scope| {
        let readers: Vec<_> = (0..readers.min(MOST_READERS))
            .map(|_| scope.spawn(read_some))
            .collect();
        readers
            .into_iter()
            .map(|reader| {
                reader.join().unwrap_or_else(|_| {
                    Err(anyhow::anyhow!("a thread that read transcripts panicked"))
                })
            })
            .collect()
    });
    let mut every: Vec<Transcript> = every
        .into_iter()
        .collect::<anyhow::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    every.sort_by_key(|read| read.session.session);
    Ok(every)
}

pub(crate) struct Counted {
    pub sessions: Vec<SessionCalls>,
    pub opened: HashMap<Session, Opened>,
    pub workspaces: HashMap<SessionKey, PathBuf>,
}

struct Taking {
    at_micros: i64,
    may_be: Vec<String>,
}

struct Span {
    transcript: usize,
    micros: RangeInclusive<i64>,
}

impl Taking {
    fn transcript(&self, spans: &HashMap<String, Span>) -> Option<usize> {
        let known = || self.may_be.iter().filter_map(|session| spans.get(session));
        known()
            .find(|span| span.micros.contains(&self.at_micros))
            .or_else(|| known().next_back())
            .map(|span| span.transcript)
    }
}

impl StateLog {
    fn takings(&self) -> anyhow::Result<HashMap<i64, Taking>> {
        let threads = Threads::read(&self.state_dir)?;
        let mut takings = HashMap::new();
        for row in self.reader.query(TAKEN_BY_AN_OPENED_SESSION)?.rows {
            let [event, at, session, thread] = row.as_slice() else {
                anyhow::bail!("an event of a taken unit has {} columns, not 4", row.len());
            };
            let may_be = match (session.as_str(), thread.as_str()) {
                (Some(session), _) => vec![session.to_owned()],
                (None, Some(thread)) => threads.sessions_of(thread),
                (None, None) => continue,
            };
            takings.insert(
                event.as_i64().context("the id of an event is no integer")?,
                Taking {
                    at_micros: at.as_i64().context("the time of an event is no integer")?,
                    may_be,
                },
            );
        }
        Ok(takings)
    }

    pub(crate) fn with_opened(
        &self,
        logged: Vec<SessionCalls>,
        mut workspaces: HashMap<SessionKey, PathBuf>,
        found: &[OpenedTranscripts],
    ) -> anyhow::Result<Counted> {
        let mut transcripts = read_all(found)?;
        let takings = self.takings()?;
        let spans: HashMap<String, Span> = transcripts
            .iter()
            .enumerate()
            .map(|(transcript, read)| {
                let micros = read.first_at_micros..=read.session.last_at_micros;
                (read.about.id.clone(), Span { transcript, micros })
            })
            .collect();
        let mut opened = HashMap::new();
        let mut sessions = Vec::new();
        for run in logged {
            let key = run.session.key;
            let first_call = run.calls.first().and_then(|call| call.logged.event);
            let taking = [run.ended_by, first_call]
                .into_iter()
                .flatten()
                .find_map(|event| takings.get(&event));
            if let Some(taking) = taking {
                let whole = taking
                    .transcript(&spans)
                    .and_then(|at| transcripts.get_mut(at));
                if let Some(whole) = whole {
                    whole.about.units.extend(key.unit());
                    whole.about.trees.extend(workspaces.get(&key).cloned());
                    continue;
                }
                let taken = Opened {
                    id: taking.may_be.first().cloned().unwrap_or_default(),
                    units: key.unit().into_iter().collect(),
                    trees: Vec::new(),
                };
                opened.insert(run.session, taken);
            }
            sessions.push(run);
        }
        for read in transcripts {
            let session = read.session.session;
            workspaces.extend(read.started_in.map(|started_in| (session.key, started_in)));
            opened.insert(session, read.about);
            sessions.push(read.session);
        }
        Ok(Counted {
            sessions,
            opened,
            workspaces,
        })
    }
}
