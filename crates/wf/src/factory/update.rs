use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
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
}
