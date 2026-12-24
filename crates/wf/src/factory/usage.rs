use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;

use super::Factory;
use crate::output::Output;

impl Factory {
    pub(super) fn usage(
        &self,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let file = lane::usage_file()
            .context("the usage file is under HOME, which is not set: set HOME or WF_USAGE_FILE")?;
        let mut plans = self.plans();
        let first = plans.next();
        let now = clock();
        let show = |plan: lane::Plan| {
            crate::usage::shown(Some(plan), &plan.file(&file), *self.pause_below, now)
        };
        let mut usage = first
            .map(show)
            .unwrap_or_else(|| crate::usage::shown(None, &file, *self.pause_below, now));
        for plan in plans {
            if Some(plan) != first && !usage.other_plans.iter().any(|p| p.provider == Some(plan)) {
                usage.other_plans.push(show(plan));
            }
        }
        out.show(&usage)?;
        Ok(ExitCode::SUCCESS)
    }
}
