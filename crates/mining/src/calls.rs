use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::OpenedTranscripts;
use lane::IssueRef;
use wf::report::shell::{Pipeline, SubmitCommand, Variables, pipelines};
use wf::report::{BASH_TOOL, LoggedCall, LoggedEnd, SessionKey, Sources, Step};

use crate::assignment::AssignmentFiles;
use crate::check_reruns::CheckReruns;
use crate::empty_inputs::EmptyInput;
use crate::looks::LookedInOn;
use crate::offers::Offered;
use crate::opened::{CallResult, Counted, Opened, Picked};
use crate::owners::OwnerSessions;

pub(crate) const HOME: &str = "HOME";

pub struct StateLog {
    pub(crate) reader: logdb::Reader,
    pub(crate) state_dir: PathBuf,
    assignment_files: AssignmentFiles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Session {
    pub key: SessionKey,
    pub step: Step,
    pub run: usize,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub session: Session,
    pub logged: LoggedCall,
    pub input_was_cut: bool,
    pub result: Option<CallResult>,
    pub(crate) fields_given: BTreeSet<String>,
    pub(crate) agent: usize,
    pub(crate) unit_held: Option<i64>,
    pub submits: bool,
    pub pipelines_besides_submit: Vec<Pipeline>,
}

#[derive(Debug, Clone)]
pub struct SessionCalls {
    pub session: Session,
    pub effect: Option<i64>,
    pub(crate) ended_by: Option<i64>,
    pub last_at_micros: i64,
    pub calls_ran: Option<usize>,
    pub calls: Vec<Call>,
}

impl SessionCalls {
    pub(crate) fn is_from_the_log(&self) -> bool {
        self.ended_by.is_some() || self.calls.iter().any(|call| call.logged.event.is_some())
    }

    pub(crate) fn calls_missing(&self) -> bool {
        self.calls_ran.is_none_or(|ran| self.calls.len() < ran)
    }
}

#[derive(Debug, Clone)]
pub struct Calls {
    pub picked: Picked,
    pub sessions: Vec<SessionCalls>,
    pub opened: HashMap<Session, Opened>,
    pub offers: HashMap<Session, Offered>,
    pub first_logged_micros: HashMap<String, i64>,
    pub workspaces: HashMap<SessionKey, PathBuf>,
    pub unit_titles: HashMap<i64, String>,
    pub unit_issues: HashMap<i64, IssueRef>,
    pub(crate) assignment_files: AssignmentFiles,
    pub owner_jobs: Vec<String>,
    pub state_dir: PathBuf,
    pub home: Option<PathBuf>,
    pub looked_in_on_while_running: Vec<LookedInOn>,
    pub owner_sessions: OwnerSessions,
    pub check_reruns: CheckReruns,
    pub empty_inputs: Vec<EmptyInput>,
}

impl StateLog {
    pub fn open(state_dir: &Path) -> anyhow::Result<StateLog> {
        let log = wf::log_path(state_dir);
        let store = state_dir.join(wf::DATABASE_FILE);
        let reader = logdb::Reader::open(&log, Some(&store)).with_context(|| {
            format!(
                "cannot read the log at {} with the store at {}",
                log.display(),
                store.display()
            )
        })?;
        Ok(StateLog {
            reader,
            state_dir: state_dir.to_path_buf(),
            assignment_files: AssignmentFiles::default(),
        })
    }

    pub fn with_assignment_in(mut self, files: AssignmentFiles) -> StateLog {
        self.assignment_files = files;
        self
    }

    pub(crate) fn sources(&self) -> anyhow::Result<Sources> {
        Ok(wf::report::load(&self.reader, true, &self.state_dir, None)?)
    }

    pub fn calls(&self, since_micros: Option<i64>, owner_jobs: &[String]) -> anyhow::Result<Calls> {
        let sources = self.sources()?;
        let counted = Counted {
            sessions: sessions_of(&sources, since_micros),
            opened: HashMap::new(),
            workspaces: sources.workspaces,
        };
        self.calls_in(Picked::Lanes, counted, since_micros, owner_jobs)
    }

    pub fn calls_picked(
        &self,
        picked: Picked,
        found: &[OpenedTranscripts],
        since_micros: Option<i64>,
        owner_jobs: &[String],
    ) -> anyhow::Result<Calls> {
        if picked == Picked::Lanes {
            return self.calls(since_micros, owner_jobs);
        }
        let sources = self.sources()?;
        let logged = sessions_of(&sources, None);
        let mut counted = self.with_opened(logged, sources.workspaces, found)?;
        counted.sessions.retain(|session| {
            since_micros.is_none_or(|since| session.last_at_micros >= since)
                && (picked == Picked::Both || counted.opened.contains_key(&session.session))
        });
        self.calls_in(picked, counted, since_micros, owner_jobs)
    }

    fn calls_in(
        &self,
        picked: Picked,
        counted: Counted,
        since_micros: Option<i64>,
        owner_jobs: &[String],
    ) -> anyhow::Result<Calls> {
        let Counted {
            sessions,
            opened,
            workspaces,
        } = counted;
        let unit_titles = self.unit_titles()?;
        Ok(Calls {
            check_reruns: self.check_reruns(since_micros, &unit_titles)?,
            empty_inputs: self.empty_inputs(since_micros, &unit_titles)?,
            offers: self.known_offers(&sessions)?,
            picked,
            sessions,
            opened,
            first_logged_micros: self.first_logged_micros()?,
            workspaces,
            unit_titles,
            unit_issues: self.unit_issues()?,
            assignment_files: self.assignment_files.clone(),
            owner_jobs: owner_jobs.to_vec(),
            state_dir: std::path::absolute(&self.state_dir)
                .with_context(|| format!("cannot make {} absolute", self.state_dir.display()))?,
            home: std::env::home_dir(),
            looked_in_on_while_running: self.looked_in_on_while_running(since_micros)?,
            owner_sessions: self.owner_sessions(since_micros, owner_jobs)?,
        })
    }

    fn first_logged_micros(&self) -> anyhow::Result<HashMap<String, i64>> {
        Ok(self
            .reader
            .query("SELECT name, MIN(at) FROM event GROUP BY name")?
            .rows
            .into_iter()
            .filter_map(|row| Some((row.first()?.as_str()?.to_owned(), row.get(1)?.as_i64()?)))
            .collect())
    }

    fn unit_titles(&self) -> anyhow::Result<HashMap<i64, String>> {
        Ok(self
            .reader
            .query("SELECT id, title FROM state.unit")?
            .rows
            .into_iter()
            .filter_map(|row| Some((row.first()?.as_i64()?, row.get(1)?.as_str()?.to_owned())))
            .collect())
    }

    fn unit_issues(&self) -> anyhow::Result<HashMap<i64, IssueRef>> {
        Ok(self
            .reader
            .query("SELECT id, payload FROM state.unit")?
            .rows
            .into_iter()
            .filter_map(|row| {
                let issue = serde_json::from_str(row.get(1)?.as_str()?).ok()?;
                Some((row.first()?.as_i64()?, issue))
            })
            .collect())
    }
}

impl Calls {
    pub(crate) fn before_first_edit<'a>(&self, session: &'a SessionCalls) -> Vec<&'a Call> {
        session
            .calls
            .iter()
            .filter(|call| !call.submits)
            .take_while(|call| !call.logged.edits(&self.workspaces))
            .collect()
    }

    pub(crate) fn never_edits(&self, session: &SessionCalls) -> bool {
        !session
            .calls
            .iter()
            .any(|call| !call.submits && call.logged.edits(&self.workspaces))
    }

    pub fn directory<'a>(&'a self, call: &'a Call) -> Option<&'a Path> {
        let of_the_run = self
            .workspaces
            .get(&call.session.key)
            .filter(|_| call.logged.cwd.is_none());
        of_the_run
            .map(PathBuf::as_path)
            .or_else(|| call.logged.directory(&self.workspaces))
    }

    pub(crate) fn variables_given_to_the_shell(&self) -> Variables {
        let state_dir = Some((lane::WF_STATE_DIR, &self.state_dir));
        let home = self.home.as_ref().map(|home| (HOME, home));
        state_dir
            .into_iter()
            .chain(home)
            .map(|(name, path)| (name.to_owned(), path.display().to_string()))
            .collect()
    }

    pub(crate) fn units_of(&self, session: Session) -> BTreeSet<i64> {
        match self.opened.get(&session) {
            Some(opened) => opened.units.clone(),
            None => session.key.unit().into_iter().collect(),
        }
    }

    pub(crate) fn units_among(&self, sessions: &BTreeSet<Session>) -> BTreeSet<i64> {
        sessions
            .iter()
            .flat_map(|session| self.units_of(*session))
            .collect()
    }

    pub(crate) fn opened_session(&self, session: Session) -> Option<String> {
        self.opened
            .get(&session)
            .filter(|_| session.key.unit().is_none())
            .map(|opened| opened.id.clone())
    }

    pub fn in_work_tree(&self, call: &Call, path: &str) -> String {
        if let Some((opened, from)) = self.opened.get(&call.session).zip(call.logged.cwd.as_ref()) {
            return opened.in_its_tree(path, from);
        }
        wf::report::relative(path, self.directory(call))
    }
}

enum Entry<'a> {
    End(&'a LoggedEnd),
    Call(&'a LoggedCall),
}

impl Entry<'_> {
    fn event(&self) -> Option<i64> {
        match self {
            Entry::End(end) => Some(end.event),
            Entry::Call(call) => call.event,
        }
    }

    fn attempt(&self) -> (SessionKey, Step) {
        let (key, step) = match self {
            Entry::End(end) => (end.session, end.step),
            Entry::Call(call) => (call.session, call.step),
        };
        (key.without_job(), step)
    }
}

struct Run<'a> {
    key: SessionKey,
    step: Step,
    end: Option<&'a LoggedEnd>,
    calls: Vec<&'a LoggedCall>,
}

impl<'a> Run<'a> {
    fn ended(end: &'a LoggedEnd) -> Run<'a> {
        Run {
            key: end.session,
            step: end.step,
            end: Some(end),
            calls: Vec::new(),
        }
    }

    fn calling(call: &'a LoggedCall) -> Run<'a> {
        Run {
            key: call.session,
            step: call.step,
            end: None,
            calls: vec![call],
        }
    }

    fn is_ended_by(&self, end: &LoggedEnd) -> bool {
        self.end.is_none() && ends_after_its_calls(end) && self.key == end.session
    }

    fn goes_on_with(&self, call: &LoggedCall) -> bool {
        let same_job = call.session.job().is_none() || call.session.job() == self.key.job();
        same_job
            && !self.end.is_some_and(ends_after_its_calls)
            && self.calls.last().is_none_or(|last| call.n > last.n)
    }

    fn last_at_micros(&self) -> i64 {
        let end = self.end.map(|end| end.at_micros);
        let calls = self.calls.iter().filter_map(|call| call.at_micros);
        calls.chain(end).max().unwrap_or_default()
    }
}

fn ends_after_its_calls(end: &LoggedEnd) -> bool {
    end.session.job().is_none()
}

fn runs_of(sources: &Sources) -> Vec<Run<'_>> {
    let mut entries: Vec<Entry<'_>> = sources
        .ends
        .iter()
        .map(Entry::End)
        .chain(sources.calls.iter().map(Entry::Call))
        .collect();
    entries.sort_by_key(Entry::event);
    let mut runs: Vec<Run<'_>> = Vec::new();
    let mut latest: HashMap<(SessionKey, Step), usize> = HashMap::new();
    for entry in entries {
        let attempt = entry.attempt();
        let run = latest
            .get(&attempt)
            .and_then(|latest| runs.get_mut(*latest));
        let next = match (entry, run) {
            (Entry::End(end), Some(run)) if run.is_ended_by(end) => {
                run.end = Some(end);
                continue;
            }
            (Entry::Call(call), Some(run)) if run.goes_on_with(call) => {
                run.calls.push(call);
                continue;
            }
            (Entry::End(end), _) => Run::ended(end),
            (Entry::Call(call), _) => Run::calling(call),
        };
        latest.insert(attempt, runs.len());
        runs.push(next);
    }
    runs
}

pub(crate) fn sessions_of(sources: &Sources, since_micros: Option<i64>) -> Vec<SessionCalls> {
    let submits: HashMap<SessionKey, SubmitCommand> = sources
        .submit_commands
        .iter()
        .filter_map(|(key, logged)| Some((*key, SubmitCommand::as_logged(logged)?)))
        .collect();
    let mut runs_before: HashMap<(SessionKey, Step), usize> = HashMap::new();
    runs_of(sources)
        .into_iter()
        .map(|run| {
            let before = runs_before.entry((run.key, run.step)).or_default();
            let session = Session {
                key: run.key,
                step: run.step,
                run: *before,
            };
            *before += 1;
            let submit = submits.get(&run.key);
            SessionCalls {
                session,
                effect: run.end.and_then(|end| end.effect),
                ended_by: run.end.map(|end| end.event),
                last_at_micros: run.last_at_micros(),
                calls_ran: run.end.and_then(|end| end.tool_calls),
                calls: run
                    .calls
                    .iter()
                    .map(|logged| call_of(session, logged, submit))
                    .collect(),
            }
        })
        .filter(|session| since_micros.is_none_or(|since| session.last_at_micros >= since))
        .collect()
}

pub(crate) fn call_of(
    session: Session,
    logged: &LoggedCall,
    submit: Option<&SubmitCommand>,
) -> Call {
    let mut pipelines_besides_submit = if logged.tool == BASH_TOOL {
        pipelines(&logged.input)
    } else {
        Vec::new()
    };
    pipelines_besides_submit.retain(|pipeline| !submit.is_some_and(|submit| submit.runs(pipeline)));
    Call {
        session,
        logged: logged.clone(),
        input_was_cut: logged.input_reached_limit(),
        result: None,
        fields_given: BTreeSet::new(),
        agent: 0,
        unit_held: session.key.unit(),
        submits: logged.submits(submit),
        pipelines_besides_submit,
    }
}
