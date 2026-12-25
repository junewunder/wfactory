use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use lane::{OwnerChecks, Places, VERIFIED_PARTS};

use super::Factory;
use crate::output::Output;
use crate::verified::ForAPullRequest;

impl Factory {
    pub(super) fn verified(
        &self,
        pull_request: bool,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let (scope, repo, mut store) = self.checks_of_this_checkout(state_dir, clock)?;
        let verified = scope.verified(
            &mut store,
            &*jobs::job_runner()?,
            clock(),
            &repo,
            &OwnerChecks::new(),
            &VERIFIED_PARTS,
        )?;
        if pull_request {
            let places = Places::of(state_dir, Some(&scope.checkout))?;
            out.show(&ForAPullRequest {
                markdown: verified.for_a_pull_request(&places),
            })?;
        } else {
            out.show(&verified)?;
        }
        Ok(ExitCode::SUCCESS)
    }
}
