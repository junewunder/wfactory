use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{NeededChecks, OwnerChecks, OwnerScope, Repo};
use serde::Serialize;
use store::Store;

use super::Factory;
use crate::by_eye_page;
use crate::cli::NeededChecksArgs;
use crate::commands::open_store;
use crate::output::{Output, Render};

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    needed: NeededChecks,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<PathBuf>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let page = self.page.as_ref().map_or_else(String::new, |page| {
            format!("\nThe page for the person is {}.", page.display())
        });
        format!("{}{page}", self.needed.human())
    }
}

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
            .with_checks_by_eye(self.checks_by_eye.clone())
            .with_steps_left_to_ci(self.left_to_ci.clone());
        Ok((scope, repo, store))
    }

    pub(super) fn needed_checks(
        &self,
        args: &NeededChecksArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let (scope, repo, mut store) = self.checks_of_this_checkout(state_dir, clock)?;
        let needed = scope.needed_checks(
            &mut store,
            &*jobs::job_runner()?,
            clock(),
            &repo,
            &OwnerChecks::new(),
        )?;
        let page = args
            .page
            .as_deref()
            .map(|to| by_eye_page::write(&needed, to))
            .transpose()?;
        out.show(&Shown { needed, page })?;
        Ok(ExitCode::SUCCESS)
    }
}
