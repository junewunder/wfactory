use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::report::shell::{Pipeline, SubmitCommand, pipelines};
use wf::report::{BASH_TOOL, LoggedCall, SessionKey, Sources};

pub struct StateLog {
    pub(crate) reader: logdb::Reader,
    state_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Session {
    pub key: SessionKey,
    pub run: usize,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub session: Session,
    pub logged: LoggedCall,
    pub pipelines_besides_submit: Vec<Pipeline>,
}

#[derive(Debug, Clone, Default)]
pub struct Calls {
    pub calls: Vec<Call>,
    pub workspaces: HashMap<SessionKey, PathBuf>,
    pub unit_titles: HashMap<i64, String>,
    pub owner_jobs: Vec<String>,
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
        })
    }

    pub fn calls(&self, since_micros: Option<i64>, owner_jobs: &[String]) -> anyhow::Result<Calls> {
        let sources = wf::report::load(&self.reader, true, &self.state_dir, since_micros)?;
        Ok(Calls {
            calls: with_sessions(&sources),
            workspaces: sources.workspaces,
            unit_titles: self.unit_titles()?,
            owner_jobs: owner_jobs.to_vec(),
        })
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
}

impl Calls {
    pub fn sessions(&self) -> usize {
        self.calls
            .iter()
            .map(|call| call.session)
            .collect::<BTreeSet<_>>()
            .len()
    }

    pub fn in_work_tree(&self, call: &Call, path: &str) -> String {
        let workspace = self.workspaces.get(&call.session.key).map(PathBuf::as_path);
        wf::report::relative(path, workspace)
    }
}

fn with_sessions(sources: &Sources) -> Vec<Call> {
    let submits: HashMap<SessionKey, SubmitCommand> = sources
        .submit_commands
        .iter()
        .filter_map(|(key, logged)| Some((*key, SubmitCommand::as_logged(logged)?)))
        .collect();
    let mut last: HashMap<SessionKey, (usize, i64)> = HashMap::new();
    sources
        .calls
        .iter()
        .map(|logged| {
            let run = match last.get(&logged.session) {
                Some((run, n)) if logged.n > *n => *run,
                Some((run, _)) => run + 1,
                None => 0,
            };
            last.insert(logged.session, (run, logged.n));
            let submit = submits.get(&logged.session);
            let mut pipelines_besides_submit = if logged.tool == BASH_TOOL {
                pipelines(&logged.input)
            } else {
                Vec::new()
            };
            pipelines_besides_submit
                .retain(|pipeline| !submit.is_some_and(|submit| submit.runs(pipeline)));
            Call {
                session: Session {
                    key: logged.session,
                    run,
                },
                logged: logged.clone(),
                pipelines_besides_submit,
            }
        })
        .collect()
}
