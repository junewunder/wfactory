use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
use crate::asked_for::{Asks, AsksForAnother};
use crate::output::Output;
use crate::update::{Answer, LastChecked};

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
