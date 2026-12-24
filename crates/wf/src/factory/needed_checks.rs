use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{OwnerChecks, OwnerScope};

use super::Factory;
use crate::commands::open_store;
use crate::output::Output;

impl Factory {
    pub(super) fn needed_checks(
        &self,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let checkout = crate::logging::git_toplevel()
            .context("no git checkout here: run it inside the one whose change you ask about")?;
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let repo = self.repo(checkout.clone());
        let scope =
            OwnerScope::new(checkout, Vec::new(), None).with_checks(self.owner_checks.clone());
        out.show(&scope.needed_checks(
            &mut store,
            &os::Systemd::new(),
            clock(),
            &repo,
            &OwnerChecks::new(),
        )?)?;
        Ok(ExitCode::SUCCESS)
    }
}
