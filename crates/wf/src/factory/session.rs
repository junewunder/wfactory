use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context;
use jiff::Timestamp;
use lane::{ClaudeCode, Codex, PastSession, Worker};
use tracker::Tracker;

use super::{DEFAULT_MODEL, Factory};
use crate::cli::SessionArgs;
use crate::commands::open_store_to_show;
use crate::output::Output;
use crate::session_shown::{Asked, Shown, chosen};
use crate::unit_name::Repositories;

type AnyWorker = Arc<dyn Worker + Send + Sync>;

impl Factory {
    pub(super) fn session(
        &self,
        args: &SessionArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        out.write_as_it_goes(|to| self.write_sessions(args, state_dir, clock(), out.json, to))?;
        Ok(ExitCode::SUCCESS)
    }

    pub(crate) fn write_sessions(
        &self,
        args: &SessionArgs,
        state_dir: &Path,
        now: Timestamp,
        json: bool,
        to: &mut dyn std::io::Write,
    ) -> anyhow::Result<()> {
        let mut store = open_store_to_show(state_dir, now)?;
        let root = crate::logging::git_toplevel();
        let repositories = Repositories {
            issue_queues: &self.issue_queues(),
            root: root.as_deref(),
        };
        let tracker = Tracker::new(&mut store);
        let id = args.unit.unit(&tracker, repositories)?;
        let (unit, _) = tracker.show(id)?;
        let ran = lane::sessions_ran(store.sql()?, state_dir, id)?;
        let asked = Asked {
            attempt: args.attempt,
            step: args.step,
            all: args.all,
        };
        let sessions = chosen(id, ran, asked)?;
        let trees: Vec<_> = sessions
            .iter()
            .map(|ran| lane::work_tree(state_dir, id, ran.attempt))
            .collect();
        let secrets = lane::secrets_near(trees.iter().map(std::path::PathBuf::as_path));
        let mut shown = Shown {
            to,
            secrets: &secrets,
            json,
            whole_calls: args.calls,
        };
        for ran in &sessions {
            let worker = self.reader_of(ran);
            shown
                .session(
                    &unit.title,
                    ran,
                    worker.as_deref().map(|worker| worker as _),
                )
                .with_context(|| {
                    format!("cannot show step {} of attempt {}", ran.step, ran.attempt)
                })?;
        }
        Ok(())
    }

    fn reader_of(&self, ran: &PastSession) -> Option<AnyWorker> {
        let named = ran
            .worker
            .name
            .as_ref()
            .and_then(|name| self.named_workers.get(name));
        let wfs_own: [AnyWorker; 2] = [
            Arc::new(ClaudeCode::new(DEFAULT_MODEL)),
            Arc::new(Codex::new("")),
        ];
        named
            .into_iter()
            .chain([&*self.worker])
            .chain(self.named_workers.values())
            .chain(&wfs_own)
            .find(|worker| worker.provider() == ran.provider)
            .cloned()
    }
}

#[cfg(test)]
mod tests;
