use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{OwnerChecks, OwnerScope, Repo};
use store::Store;

use super::Factory;
use crate::commands::open_store;
use crate::output::Output;

impl Factory {
    pub(super) fn checks_of_this_checkout(
        &self,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<(OwnerScope, Repo, Store)> {
        let checkout = crate::logging::git_toplevel()
            .context("no git checkout here: run it inside the one whose change you ask about")?;
        let store = open_store(state_dir, clock())?;
        let repo = self.repo(checkout.clone());
        let scope = OwnerScope::new(checkout, Vec::new(), None)
            .with_checks(self.owner_checks.clone())
            .with_deciding_files(self.deciding_files.clone())
            .with_checks_by_eye(self.checks_by_eye.clone());
        Ok((scope, repo, store))
    }

    pub(super) fn needed_checks(
        &self,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let (scope, repo, mut store) = self.checks_of_this_checkout(state_dir, clock)?;
        out.show(&scope.needed_checks(
            &mut store,
            &*jobs::job_runner()?,
            clock(),
            &repo,
            &OwnerChecks::new(),
        )?)?;
        Ok(ExitCode::SUCCESS)
    }
}
