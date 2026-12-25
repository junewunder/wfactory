use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
use crate::asked_for::{Asks, AsksForAnother};
use crate::output::Output;
use crate::update::{Answer, Interrupted, LastChecked, Moving};

impl Factory {
    pub(super) fn checks_for_a_newer_wf(
        &self,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let manifest = self.install()?.manifest;
        let top = crate::logging::git_toplevel().context(
            "update reads the manifest of the checkout it runs in, and this directory is not in one",
        )?;
        out.show(&Answer::asked_now(&top, &manifest, state_dir, clock)?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn moves_to_another_wf(
        &self,
        to: Option<&str>,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let install = self.install()?;
        let root = crate::logging::main_checkout().context(
            "update makes a work tree from the factory's branch, so run it inside the factory's git checkout",
        )?;
        let mut store = crate::commands::open_store(state_dir, clock())?;
        let os = os::job_runner();
        let mut jobs = jobs::Jobs::new(&mut store, &*os).with_policy(jobs::Policy {
            memory_reserve: *self.memory_reserve,
            machine_file: Some(jobs::machine_file()),
            ..jobs::Policy::default()
        });
        let ended = Moving {
            install: &install,
            branch: &self.branch,
            root: &root,
            state_dir,
            ended_by: &crate::job::ending_signals()?,
            clock,
        }
        .to(to, &mut jobs);
        let outcome = match ended {
            Ok(outcome) => outcome,
            Err(error) => {
                let Some(Interrupted(signal)) = error.downcast_ref() else {
                    return Err(error);
                };
                crate::output::error(&error);
                return Ok(crate::job::ended_by_signal(*signal));
            }
        };
        out.show(&outcome)?;
        Ok(if outcome.failed() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    pub(super) fn wf_behind(
        &self,
        top: Option<&Path>,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<LastChecked> {
        let (manifest, _) = self.built_from.as_ref()?;
        LastChecked::behind(top, manifest, state_dir, now)
    }

    pub(super) fn branch_asks_for_another_wf(
        &self,
        run: &os::Build,
        root: Option<&Path>,
        state_dir: &Path,
        limit: Duration,
    ) -> Option<AsksForAnother> {
        let (manifest, _) = self.built_from.as_ref()?;
        let asks = || Asks {
            factory: self.name.clone(),
            manifest: manifest.clone(),
            remote: self.remote.clone(),
            branch: self.branch.clone(),
        };
        let Some(root) = root.map(Path::to_owned) else {
            return Some(asks().cannot_tell(String::from(
                "status found no checkout of the factory's repository to read it from",
            )));
        };
        let (asked, state_dir, run) = (asks(), state_dir.to_owned(), run.clone());
        crate::status::within(limit, move || {
            asked.another_than(&root, &state_dir, &run, limit)
        })
        .unwrap_or_else(|| {
            Some(asks().cannot_tell(String::from(
                "git and the run's copy gave no answer in the time status waits",
            )))
        })
    }
}
