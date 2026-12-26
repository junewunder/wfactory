use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};

use super::{Finished, Merged, Stack, StackGate, StackLander, StackRound, ToGate, numbers};
use crate::Error;
use crate::company::{LoneChange, WaitsForCompany};
use crate::hand_over::HANDED_OVER_STATUS;
use crate::pull_request::Standing;

#[derive(Default)]
pub(super) struct Readiness {
    ready_since: BTreeMap<(u64, String), Timestamp>,
    unfinished_at: BTreeMap<(u64, String), Timestamp>,
    pub(super) unfinished_branches: BTreeSet<String>,
}

impl Readiness {
    pub(super) fn saw(
        &mut self,
        finished: &[Finished],
        not_finished: &[Finished],
        gate_status: &str,
        now: Timestamp,
    ) {
        let known = std::mem::take(&mut self.ready_since);
        self.ready_since = finished
            .iter()
            .map(|one| {
                let key = one.key();
                let since = known.get(&key).copied().unwrap_or_else(|| {
                    one.passed_at(gate_status)
                        .max(self.unfinished_at.get(&key).copied())
                        .map_or(now, |since| since.min(now))
                });
                (key, since)
            })
            .collect();
        self.unfinished_at = not_finished.iter().map(|one| (one.key(), now)).collect();
        self.unfinished_branches = not_finished
            .iter()
            .filter(|one| {
                !one.is_cross_repository && one.head_ref_name.starts_with(tracker::BRANCH_PREFIX)
            })
            .map(|one| one.head_ref_name.clone())
            .collect();
    }

    fn since(&self, one: &Finished, now: Timestamp) -> Timestamp {
        self.ready_since.get(&one.key()).copied().unwrap_or(now)
    }
}

impl Finished {
    fn passed_at(&self, gate_status: &str) -> Option<Timestamp> {
        self.viewed
            .status_check_rollup
            .iter()
            .filter(|check| {
                let context = check.context.as_deref();
                (context == Some(gate_status) || context == Some(HANDED_OVER_STATUS))
                    && check.standing() == Standing::Passed
            })
            .filter_map(|check| check.started_at.as_deref()?.parse().ok())
            .max()
    }
}

impl StackLander {
    pub fn a_lone_change_waits(mut self, at_most: Option<SignedDuration>) -> StackLander {
        self.lone_change_waits = at_most;
        self
    }

    pub(super) fn waits_for_company<E: From<Error>>(
        &mut self,
        stack: &Stack,
        asked: &[Finished],
        round: &StackRound,
        company_may_come: &mut dyn FnMut(&LoneChange<'_>) -> Result<bool, E>,
    ) -> Result<Option<WaitsForCompany>, E> {
        let (Some(at_most), [one]) = (self.lone_change_waits, stack.on.as_slice()) else {
            return Ok(None);
        };
        if self.most < 2 {
            return Ok(None);
        }
        let now = (self.read_clock)();
        let since = self.oldest_ready_since(stack, one, asked, round, now)?;
        let until = since.saturating_add(at_most).unwrap_or(Timestamp::MAX);
        if now >= until {
            return Ok(None);
        }
        let none_to_land = BTreeMap::new();
        let alone = LoneChange {
            gate: ToGate {
                check: StackGate::Full,
                tests: &[],
                tree: &self.tree(),
                commit: &stack.commit,
                files: &stack.files,
                pull_requests: &numbers(&stack.on),
                still_to_land: self.still_to_land.as_ref().unwrap_or(&none_to_land),
                earlier_passes: self.earlier_passes_of(stack),
                passed_quickly: false,
                free_a_low_disk_before_the_start: &|| {},
                say_it_is_still_checked: &|| {},
            },
            branch: &one.head_ref_name,
            base: &stack.base,
            unfinished_branches: &self.readiness.unfinished_branches,
        };
        Ok(company_may_come(&alone)?.then(|| WaitsForCompany {
            pull_request: one.number(),
            since,
            until,
        }))
    }

    fn oldest_ready_since(
        &self,
        stack: &Stack,
        one: &Finished,
        asked: &[Finished],
        round: &StackRound,
        now: Timestamp,
    ) -> Result<Timestamp, Error> {
        let mut oldest = self.readiness.since(one, now);
        for other in asked {
            let since = self.readiness.since(other, now);
            if since < oldest
                && let Some(files) = round.conflicts.get(&other.number())
            {
                let left_out = Merged::Conflicts(files.clone());
                let tree = self.tree();
                let (base, stacked) = (&stack.base, &stack.commit);
                if self
                    .conflicts_with_the_branch(&tree, (base, stacked), other, &left_out)?
                    .is_none()
                {
                    oldest = since;
                }
            }
        }
        Ok(oldest)
    }
}
