use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
use crate::asked_for::{Asks, AsksForAnother};
use crate::cli::UpdateArgs;
use crate::output::Output;
use crate::update::{Answer, Interrupted, LastChecked, Moving, Queue};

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
        args: &UpdateArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let queue = args.queue.then(|| self.queue_for_updates()).transpose()?;
        let install = self.install()?;
        let root = crate::logging::main_checkout().context(
            "update makes a work tree from the factory's branch, so run it inside the factory's git checkout",
        )?;
        let mut store = crate::commands::open_store(state_dir, clock())?;
        let os = jobs::job_runner()?;
        let mut jobs = jobs::Jobs::new(&mut store, &*os).with_policy(jobs::Policy {
            memory_reserve: *self.memory_reserve,
            machine_file: Some(jobs::machine_file()),
            ..jobs::Policy::default()
        });
        let ended = Moving {
            commits: &self.commits(),
            install: &install,
            branch: &self.branch,
            root: &root,
            state_dir,
            queue,
            ended_by: &crate::job::ending_signals()?,
            clock,
        }
        .to(args.to.as_deref(), &mut jobs);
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

    fn queue_for_updates(&self) -> anyhow::Result<Queue<'_>> {
        let kind = self.updates_with.as_deref().with_context(|| {
            format!(
                "update --queue adds a unit when the newer wf breaks the build, and {} does not say which kind of unit may edit its harness: write .updates_with(\"KIND\") on its Factory, where KIND is one its .program(\"KIND\", ...) works from the unit's body. Nothing was moved and nothing was added",
                self.name
            )
        })?;
        Ok(Queue { kind })
    }

    pub(super) fn wf_behind(
        &self,
        top: Option<&Path>,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<LastChecked> {
        let (manifest, _) = self.crate_built_from()?;
        LastChecked::behind(top, manifest, state_dir, now)
    }

    pub(super) fn branch_asks_for_another_wf(
        &self,
        run: &os::Build,
        root: Option<&Path>,
        state_dir: &Path,
        limit: Duration,
    ) -> Option<AsksForAnother> {
        let (manifest, _) = self.crate_built_from()?;
        let asks = || Asks {
            factory: self.name.clone(),
            manifest: manifest.to_owned(),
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

#[cfg(test)]
mod tests {
    use super::Factory;

    #[test]
    fn queueing_an_update_without_a_kind_for_it_is_refused_with_what_to_write() {
        let refused = Factory::new("f").queue_for_updates().err().unwrap();
        let said = refused.to_string();
        assert!(said.contains(".updates_with(\"KIND\")"), "{said}");
        let factory = Factory::new("f").updates_with("mend");
        assert_eq!(factory.queue_for_updates().unwrap().kind, "mend");
    }
}
