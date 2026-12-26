use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};

use super::conflicts::SettledAgain;
use super::{Finished, Merged, Stack, StackGate, StackLander, StackRound, ToGate, numbers};
use crate::Error;
use crate::company::{A_SETTLING_IS_WAITED_FOR, LoneChange, WaitsForCompany, WaitsForSettling};
use crate::hand_over::HANDED_OVER_STATUS;
use crate::pull_request::Standing;
use crate::work_start::began_in_a_session;

#[derive(Default)]
pub(super) struct Readiness {
    ready_since: BTreeMap<(u64, String), Timestamp>,
    unfinished_at: BTreeMap<(u64, String), Timestamp>,
    unfinished_heads: BTreeMap<String, String>,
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
        self.unfinished_heads = not_finished
            .iter()
            .filter(|one| {
                !one.is_cross_repository && one.head_ref_name.starts_with(tracker::BRANCH_PREFIX)
            })
            .map(|one| (one.head_ref_name.clone(), one.head().to_owned()))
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

    pub fn still_waits_for_a_settling(&self) -> bool {
        let runs = self.settled_again_now();
        let waited_for = self.settling_waited_for.as_ref();
        runs.is_some_and(|runs| waited_for.is_some_and(|(settling, _)| *settling == runs))
    }

    pub(super) fn settled_again_now(&self) -> Option<SettledAgain> {
        self.conflicts.as_ref()?.settled_again_now()
    }

    pub(super) fn waits_for_settling(
        &mut self,
        settling: SettledAgain,
        stack: &Stack,
    ) -> Option<WaitsForSettling> {
        let (number, head) = &settling.of;
        let still_to_land = self.still_to_land.as_ref()?;
        if settling.onto != stack.base
            || still_to_land.get(number) != Some(head)
            || numbers(&stack.on).contains(number)
        {
            return None;
        }
        let now = (self.read_clock)();
        let known = self.settling_waited_for.take();
        let waits = match known {
            Some((waited_for, waits)) if waited_for == settling => waits,
            _ => {
                let after = |since: Timestamp, wait: SignedDuration| {
                    since.saturating_add(wait).unwrap_or(Timestamp::MAX)
                };
                let longest =
                    A_SETTLING_IS_WAITED_FOR.max(self.lone_change_waits.unwrap_or_default());
                let held_until = after(self.held_since.unwrap_or(now), longest);
                WaitsForSettling {
                    pull_request: *number,
                    since: now,
                    until: after(now, A_SETTLING_IS_WAITED_FOR).min(held_until),
                }
            }
        };
        self.settling_waited_for = Some((settling, waits.clone()));
        (now < waits.until).then_some(waits)
    }

    pub(super) fn keeps_how_it_waits(&mut self, round: &StackRound) {
        if let Some(settling) = &round.waits_for_settling {
            self.company_wait
                .waits_for_settling(settling, &self.state_dir);
        } else if let Some(alone) = &round.waits_for_company {
            self.company_wait.waits(alone, &self.state_dir);
        } else {
            self.waits_no_longer();
            return;
        }
        let now = (self.read_clock)();
        self.held_since.get_or_insert(now);
    }

    pub(super) fn waits_no_longer(&mut self) {
        self.held_since = None;
        self.company_wait.over(&self.state_dir);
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
        let unfinished_branches = self.unfinished_and_not_a_sessions()?;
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
            unfinished_branches: &unfinished_branches,
        };
        Ok(company_may_come(&alone)?.then(|| WaitsForCompany {
            pull_request: one.number(),
            since,
            until,
        }))
    }

    fn unfinished_and_not_a_sessions(&self) -> Result<BTreeSet<String>, Error> {
        let mut branches = BTreeSet::new();
        for (branch, head) in &self.readiness.unfinished_heads {
            if !began_in_a_session(&self.git, &self.repo, head)? {
                branches.insert(branch.clone());
            }
        }
        Ok(branches)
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
                if self
                    .conflicts_with_the_branch(&tree, &stack.base, other, &left_out)?
                    .is_none()
                {
                    oldest = since;
                }
            }
        }
        Ok(oldest)
    }
}
