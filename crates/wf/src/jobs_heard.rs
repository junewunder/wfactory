use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use jobs::{Job, JobId};
use lane::OwnerScope;

use crate::hook::kept::{KEPT_UNCHANGED_FOR, KeptForSession};

const DIR: &str = "jobs-heard";

pub struct JobsHeard {
    kept: KeptForSession,
}

impl JobsHeard {
    pub fn by(state_dir: &Path, session: &str) -> JobsHeard {
        JobsHeard {
            kept: KeptForSession::in_folder(state_dir, DIR, session),
        }
    }

    pub fn by_the_session_of(state_dir: &Path, scope: &OwnerScope) -> JobsHeard {
        let first_server = scope.took_over_from.first().unwrap_or(&scope.server);
        JobsHeard::by(state_dir, scope.holder.as_ref().unwrap_or(first_server))
    }

    pub fn read(&self) -> anyhow::Result<BTreeSet<i64>> {
        self.kept.read()
    }

    pub fn add(
        &self,
        ended: impl IntoIterator<Item = JobId>,
        now: Timestamp,
    ) -> anyhow::Result<()> {
        let mut ended = ended.into_iter().map(|job| job.0).peekable();
        if ended.peek().is_none() {
            return Ok(());
        }
        let _locked = self.kept.lock()?;
        let mut heard = self.read().unwrap_or_default();
        heard.extend(ended);
        self.kept.write(&heard, now)
    }

    pub fn add_or_log(&self, ended: impl IntoIterator<Item = JobId>, now: Timestamp) {
        if let Err(error) = self.add(ended, now) {
            tracing::warn!(name: "jobs_heard.not_kept", error = format!("{error:#}"), "jobs_heard.not_kept");
        }
    }
}

pub fn is_told_no_more(job: &Job, now: Timestamp) -> bool {
    job.ended_at
        .is_some_and(|ended| now.duration_since(ended) >= KEPT_UNCHANGED_FOR)
}
