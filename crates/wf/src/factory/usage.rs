use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{PauseLevel, PlanWithLevel};
use store::Store;
use tracker::HeldByLevel;

use super::Factory;
use crate::commands::open_store_to_show;
use crate::output::Output;

impl Factory {
    pub(super) fn usage(
        &self,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let file = lane::usage_file()
            .context("the usage file is under HOME, which is not set: set HOME or WF_USAGE_FILE")?;
        let now = clock();
        let store = open_store_to_show(state_dir, now)?;
        let mut shown = Vec::new();
        for PlanWithLevel { plan, level } in self.plans_with_levels(&store)? {
            let file = plan.file(&file);
            shown.push(crate::usage::shown(Some(plan), &file, level, now));
        }
        let mut shown = shown.into_iter();
        let mut usage = shown.next().unwrap_or_else(|| {
            crate::usage::shown(None, &file, PauseLevel::from(*self.pause_below), now)
        });
        usage.other_plans = shown.collect();
        out.show(&usage)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn held_by_level(
        &self,
        store: &Store,
        now: Timestamp,
    ) -> anyhow::Result<HeldByLevel> {
        let named = self.named_workers.values().map(|worker| worker.plan());
        let plan = lane::Plan::of_every_worker(std::iter::once(self.worker.plan()).chain(named));
        let Some((plan, base)) = plan.zip(lane::usage_file()) else {
            return Ok(HeldByLevel::default());
        };
        let held = plan.held_by_level(store, &base, *self.pause_below, now)?;
        Ok(match held.any_has_its_own() {
            true => held,
            false => HeldByLevel::default(),
        })
    }

    pub(super) fn plans_with_levels(&self, store: &Store) -> anyhow::Result<Vec<PlanWithLevel>> {
        let mut plans: Vec<lane::Plan> = Vec::new();
        for plan in self.plans() {
            if !plans.contains(&plan) {
                plans.push(plan);
            }
        }
        plans
            .into_iter()
            .map(|plan| Ok(plan.with_level(store, *self.pause_below)?))
            .collect()
    }
}
