use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;

use anyhow::Context;
use facts::{Event, OpenedTranscripts, Threads, ToldOf, What};
use jiff::Timestamp;
use lane::ToolCall;
use secrets::Secrets;
use serde::Serialize;
use serde_json::Value;
use tracker::UnitId;
use wf::report::{LoggedCall, SessionKey, Step};

use crate::call_failures::FailureRules;
use crate::calls::{Call, Session, SessionCalls, StateLog, call_of};
use crate::detectors::DETECTORS;
use crate::given::MICROS_IN_A_MILLI;
use crate::repo_pieces::Piece;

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
    pub fails_with: Option<String>,
    pub at_micros: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub id: String,
    pub units: BTreeSet<i64>,
    trees: Vec<PathBuf>,
    pub(crate) pieces: PiecesMet,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PiecesMet {
    pub told_of: ToldOf,
    pub used: Vec<(Piece, Timestamp)>,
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
    held: Vec<Held>,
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
    pieces: PiecesMet,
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
                let used = Piece::used_by(&tool, &input).into_iter();
                self.pieces.used.extend(used.map(|piece| (piece, event.at)));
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
                ..
            } => {
                let made = call
                    .and_then(|call| self.by_id.get(&call))
                    .and_then(|at| self.calls.get_mut(*at));
                if let Some(made) = made {
                    let used = Piece::ran_as_needed(&made.tool, &made.input, &said).into_iter();
                    self.pieces.used.extend(used.map(|piece| (piece, made.at)));
                    made.result = Some(CallResult {
                        failed,
                        refused,
                        exit,
                        said,
                        fails_with: None,
                        at_micros: event.at.as_microsecond(),
                    });
                }
            }
            What::Message { text, .. } => {
                let called = facts::skill_called_for_in(&text).map(Piece::skill);
                self.pieces
                    .used
                    .extend(called.map(|piece| (piece, event.at)));
            }
            What::Answer { .. }
            | What::Tokens { .. }
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::Interruption
            | What::ProviderError { .. } => {}
        }
    }
}

#[derive(Default)]
struct SecretsNear(Mutex<HashMap<PathBuf, Secrets>>);

impl SecretsNear {
    fn of<'a>(&self, places: impl Iterator<Item = &'a Path>) -> Secrets {
        let places: BTreeSet<&Path> = places.collect();
        let that_remain: BTreeSet<&Path> = places
            .into_iter()
            .filter_map(|place| place.ancestors().find(|folder| folder.is_dir()))
            .collect();
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        that_remain
            .into_iter()
            .fold(Secrets::default(), |all, folder| {
                all.and(
                    known
                        .entry(folder.to_path_buf())
                        .or_insert_with(|| lane::secrets_near([folder])),
                )
            })
    }
}

fn whole_session(file: usize) -> Session {
    Session {
        key: SessionKey::OfTranscript {
            file,
            by_subagent: false,
        },
        step: Step::Session,
        run: 0,
    }
}

fn read(
    at: usize,
    found: &OpenedTranscripts,
    trees: &TreesTaken,
    near: &SecretsNear,
    rules: &FailureRules,
) -> anyhow::Result<Option<Transcript>> {
    let mut reading = Reading::default();
    for (file, path) in found.files().enumerate() {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
        let mut told_of = ToldOf::default();
        reading.broken_lines += facts::read_with_what_it_was_told_of(
            lines,
            |event| reading.take(file, event),
            |told| {
                told_of.skills.extend(told.skills);
                told_of.agents.extend(told.agents);
            },
        )
        .with_context(cannot_read)?;
        reading.pieces.told_of.skills.extend(told_of.skills);
        reading.pieces.told_of.agents.extend(told_of.agents);
    }
    let Some((first, last)) = reading.first.zip(reading.last) else {
        return Ok(None);
    };
    let started_in = reading.calls.iter().find_map(|made| made.cwd.clone());
    let ran_in = reading.calls.iter().filter_map(|made| made.cwd.as_deref());
    let secrets = near.of(ran_in.chain(trees.of(&found.session)));
    let mut calls = reading.calls;
    calls.sort_by_key(|made| made.at);
    let session = whole_session(at);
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
                .map(|(n, made)| made.into_call(session, n, &secrets, rules))
                .collect(),
        },
        about: Opened {
            id: found.session.clone(),
            units: BTreeSet::new(),
            trees: started_in.iter().cloned().collect(),
            pieces: reading.pieces,
        },
        held: Vec::new(),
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
    fn into_call(self, session: Session, n: i64, secrets: &Secrets, rules: &FailureRules) -> Call {
        let fields_given = self
            .input
            .as_object()
            .into_iter()
            .flat_map(|fields| fields.keys().map(|field| secrets.hide(field)))
            .collect();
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
        let call = call_of(session, &logged, None);
        let result = self.result.map(|result| {
            let whole = CallResult {
                said: secrets.hide(&result.said),
                ..result
            };
            CallResult {
                fails_with: rules.shape(&call, &whole),
                said: ends_of(&whole.said),
                ..whole
            }
        });
        Call {
            input_was_cut: false,
            agent: self.agent,
            result,
            fields_given,
            ..call
        }
    }
}

fn read_all(found: &[OpenedTranscripts], trees: &TreesTaken) -> anyhow::Result<Vec<Transcript>> {
    let readers = thread::available_parallelism().map_or(1, usize::from);
    let near = SecretsNear::default();
    let rules = FailureRules::new()?;
    let next = AtomicUsize::new(0);
    let read_some = || {
        let mut some = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(one) = found.get(at) else {
                return Ok(some);
            };
            some.extend(read(at, one, trees, &near, &rules)?);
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

struct TreesTaken {
    state_dir: PathBuf,
    by_session: HashMap<String, BTreeSet<PathBuf>>,
}

impl TreesTaken {
    fn of(&self, session: &str) -> impl Iterator<Item = &Path> {
        self.by_session
            .get(session)
            .into_iter()
            .flatten()
            .chain([&self.state_dir])
            .map(PathBuf::as_path)
    }
}

struct Held {
    unit: i64,
    micros: RangeInclusive<i64>,
}

fn held_at(held: &[Held], at_micros: i64) -> Option<i64> {
    held.iter()
        .filter(|held| held.micros.contains(&at_micros))
        .min_by_key(|held| *held.micros.end())
        .map(|held| held.unit)
}

fn joined(
    runs: Vec<SessionCalls>,
    session: Session,
    workspaces: &HashMap<SessionKey, PathBuf>,
) -> SessionCalls {
    SessionCalls {
        session,
        effect: None,
        ended_by: runs.iter().filter_map(|run| run.ended_by).max(),
        last_at_micros: runs
            .iter()
            .map(|run| run.last_at_micros)
            .max()
            .unwrap_or_default(),
        calls_ran: runs.iter().map(|run| run.calls_ran).sum(),
        calls: (0..)
            .zip(runs.into_iter().flat_map(|run| run.calls))
            .map(|(n, call)| Call {
                session,
                logged: LoggedCall {
                    session: session.key,
                    n,
                    cwd: workspaces.get(&call.session.key).cloned(),
                    ..call.logged
                },
                ..call
            })
            .collect(),
    }
}

struct Span {
    transcript: usize,
    micros: RangeInclusive<i64>,
}

impl Taking {
    fn of<'a>(run: &SessionCalls, takings: &'a HashMap<i64, Taking>) -> Option<&'a Taking> {
        let first_call = run.calls.first().and_then(|call| call.logged.event);
        [run.ended_by, first_call]
            .into_iter()
            .flatten()
            .find_map(|event| takings.get(&event))
    }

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

    fn trees_taken(
        &self,
        logged: &[SessionCalls],
        takings: &HashMap<i64, Taking>,
        workspaces: &HashMap<SessionKey, PathBuf>,
    ) -> TreesTaken {
        let mut by_session: HashMap<String, BTreeSet<PathBuf>> = HashMap::new();
        for run in logged {
            let key = run.session.key;
            let attempt = key
                .attempt()
                .and_then(|attempt| u32::try_from(attempt).ok());
            let own = key
                .unit()
                .zip(attempt)
                .map(|(unit, attempt)| lane::work_tree(&self.state_dir, UnitId(unit), attempt));
            let trees = || own.iter().chain(workspaces.get(&key)).cloned();
            for session in Taking::of(run, takings)
                .into_iter()
                .flat_map(|taking| &taking.may_be)
            {
                by_session
                    .entry(session.clone())
                    .or_default()
                    .extend(trees());
            }
        }
        TreesTaken {
            state_dir: self.state_dir.clone(),
            by_session,
        }
    }

    pub(crate) fn with_opened(
        &self,
        logged: Vec<SessionCalls>,
        mut workspaces: HashMap<SessionKey, PathBuf>,
        found: &[OpenedTranscripts],
    ) -> anyhow::Result<Counted> {
        let takings = self.takings()?;
        let steps = self.steps()?;
        let trees = self.trees_taken(&logged, &takings, &workspaces);
        let mut transcripts = read_all(found, &trees)?;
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
        let mut with_no_transcript: BTreeMap<String, Vec<SessionCalls>> = BTreeMap::new();
        for run in logged {
            let key = run.session.key;
            if let Some(taking) = Taking::of(&run, &takings) {
                let whole = taking
                    .transcript(&spans)
                    .and_then(|at| transcripts.get_mut(at));
                if let Some(whole) = whole {
                    whole.about.units.extend(key.unit());
                    whole.about.trees.extend(workspaces.get(&key).cloned());
                    let taken_at = steps
                        .that_ran(key, run.session.step, run.effect)
                        .map_or(i64::MIN, |step| step.started_at_millis * MICROS_IN_A_MILLI);
                    whole.held.extend(key.unit().map(|unit| Held {
                        unit,
                        micros: taken_at..=run.last_at_micros,
                    }));
                    continue;
                }
                let id = taking.may_be.first().cloned().unwrap_or_default();
                with_no_transcript.entry(id).or_default().push(run);
                continue;
            }
            sessions.push(run);
        }
        for (file, (id, mut runs)) in (found.len()..).zip(with_no_transcript) {
            let mut seen = HashSet::new();
            runs.retain(|run| run.effect.is_none_or(|effect| seen.insert(effect)));
            let trees: Vec<PathBuf> = runs
                .iter()
                .filter_map(|run| workspaces.get(&run.session.key).cloned())
                .collect();
            let units = runs
                .iter()
                .filter_map(|run| run.session.key.unit())
                .collect();
            let whole = match <[SessionCalls; 1]>::try_from(runs) {
                Ok([run]) => run,
                Err(runs) => {
                    let session = whole_session(file);
                    let whole = joined(runs, session, &workspaces);
                    workspaces.extend(trees.first().map(|tree| (session.key, tree.clone())));
                    whole
                }
            };
            let pieces = PiecesMet::default();
            opened.insert(
                whole.session,
                Opened {
                    id,
                    units,
                    trees,
                    pieces,
                },
            );
            sessions.push(whole);
        }
        for mut read in transcripts {
            for call in &mut read.session.calls {
                call.unit_held = call
                    .logged
                    .at_micros
                    .and_then(|at_micros| held_at(&read.held, at_micros));
            }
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
