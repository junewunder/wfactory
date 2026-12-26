use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use jobs::{Job, JobId};
use lane::{OwnerScope, SessionIds};
use store::Store;

use crate::hook::App;
use crate::hook::kept::{KEPT_UNCHANGED_FOR, KeptForSession};
use crate::session_server::ServedAs;

const DIR: &str = "jobs-heard";

pub struct JobsHeard {
    kept: KeptForSession,
    kept_by_its_servers: Vec<KeptForSession>,
}

impl JobsHeard {
    fn by(state_dir: &Path, session: &str) -> JobsHeard {
        JobsHeard {
            kept: KeptForSession::in_folder(state_dir, DIR, session),
            kept_by_its_servers: Vec::new(),
        }
    }

    fn by_the_session_served_as(state_dir: &Path, served_as: &ServedAs) -> Option<JobsHeard> {
        let session = served_as.holder.as_ref().or(served_as.servers.first())?;
        Some(JobsHeard {
            kept_by_its_servers: served_as
                .servers
                .iter()
                .map(|server| KeptForSession::in_folder(state_dir, DIR, server))
                .collect(),
            ..JobsHeard::by(state_dir, session)
        })
    }

    pub fn by_the_session_of(state_dir: &Path, scope: &OwnerScope) -> JobsHeard {
        JobsHeard::by_the_session_served_as(state_dir, &ServedAs::of(scope))
            .unwrap_or_else(|| JobsHeard::by(state_dir, &scope.server))
    }

    fn by_the_session_running_this_command(
        state_dir: &Path,
        store: &Store,
    ) -> anyhow::Result<Option<JobsHeard>> {
        let served_as = match App::process_running_this_command() {
            Some(app) => ServedAs::to_the_app(app, state_dir)?,
            None => None,
        };
        let served_as = match served_as {
            Some(served_as) => served_as,
            None => ServedAs {
                servers: Vec::new(),
                holder: holder_running_this_command(store)?,
                waits_for_a_call_to_name_it: false,
            },
        };
        Ok(JobsHeard::by_the_session_served_as(state_dir, &served_as))
    }

    pub fn read(&self) -> anyhow::Result<BTreeSet<i64>> {
        let mut heard: BTreeSet<i64> = self.kept.read()?;
        for kept in &self.kept_by_its_servers {
            heard.extend(kept.read::<BTreeSet<i64>>()?);
        }
        Ok(heard)
    }

    pub fn add(
        &self,
        ended: impl IntoIterator<Item = JobId>,
        now: Timestamp,
    ) -> anyhow::Result<BTreeSet<JobId>> {
        let mut ended = ended.into_iter().peekable();
        if ended.peek().is_none() {
            return Ok(BTreeSet::new());
        }
        let _locked = self.kept.lock()?;
        let mut heard = self.read().unwrap_or_default();
        let first_heard_now = ended.filter(|job| heard.insert(job.0)).collect();
        self.kept.write(&heard, now)?;
        Ok(first_heard_now)
    }

    pub fn add_or_log(&self, ended: impl IntoIterator<Item = JobId>, now: Timestamp) {
        if let Err(error) = self.add(ended, now) {
            log_not_kept(&error);
        }
    }
}

pub fn holder_running_this_command(store: &Store) -> anyhow::Result<Option<String>> {
    let of_the_shell = SessionIds::of(|name| std::env::var(name).ok());
    let ids = match &of_the_shell.session {
        Some(session) => {
            SessionIds::on_record(store.sql()?, &App::ClaudeCode.to_string(), session)?
        }
        None => of_the_shell,
    };
    Ok(ids.holder())
}

pub fn heard_by_this_command(
    state_dir: &Path,
    store: &Store,
    ended: impl IntoIterator<Item = JobId>,
    now: Timestamp,
) {
    match JobsHeard::by_the_session_running_this_command(state_dir, store) {
        Ok(Some(jobs_heard)) => jobs_heard.add_or_log(ended, now),
        Ok(None) => {}
        Err(error) => log_not_kept(&error),
    }
}

fn log_not_kept(error: &anyhow::Error) {
    tracing::warn!(name: "jobs_heard.not_kept", error = format!("{error:#}"), "jobs_heard.not_kept");
}

pub fn is_told_no_more(job: &Job, now: Timestamp) -> bool {
    job.ended_at
        .is_some_and(|ended| now.duration_since(ended) >= KEPT_UNCHANGED_FOR)
}
