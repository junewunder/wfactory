use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use synthetic::{Change, Plan, Script};

const CHANGES_TO_A_BREAKING_PAIR: usize = 20;
const CHANGES_TO_A_PAIR_ON_ONE_FILE: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub changes: usize,
    pub session_time: Duration,
    pub gate_time: Duration,
}

impl Workload {
    fn plan(&self) -> Plan {
        let breaking_pairs = self.changes / CHANGES_TO_A_BREAKING_PAIR;
        let on_one_file = self.changes / CHANGES_TO_A_PAIR_ON_ONE_FILE;
        let conflicting_pairs = on_one_file.div_ceil(2);
        Plan {
            seed: self.seed,
            independent: self.changes - 2 * (breaking_pairs + on_one_file),
            merging_pairs: on_one_file - conflicting_pairs,
            conflicting_pairs,
            breaking_pairs,
            ..Plan::default()
        }
    }

    pub fn script(&self) -> Script {
        Script::generate(&self.plan())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assigned {
    pub workload: Workload,
    pub change: String,
}

impl Assigned {
    pub fn change_in<'s>(&self, script: &'s Script) -> anyhow::Result<&'s Change> {
        script
            .changes()
            .iter()
            .find(|change| change.id.as_str() == self.change)
            .with_context(|| {
                format!(
                    "the script of {:?} holds no change {}: queue units with rehearse",
                    self.workload, self.change
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use synthetic::Plan;

    use super::Workload;

    fn of(changes: usize) -> Workload {
        Workload {
            seed: 7,
            changes,
            session_time: Default::default(),
            gate_time: Default::default(),
        }
    }

    #[test]
    fn a_few_changes_are_independent_and_more_bring_shared_files_and_breaking_pairs() {
        let independent = |independent| Plan {
            seed: 7,
            independent,
            ..Plan::default()
        };
        assert_eq!(of(4).plan(), independent(4));
        assert_eq!(of(9).plan(), independent(9));
        assert_eq!(
            of(40).plan(),
            Plan {
                merging_pairs: 2,
                conflicting_pairs: 2,
                breaking_pairs: 2,
                ..independent(28)
            }
        );
    }

    #[test]
    fn the_script_holds_as_many_changes_as_were_asked_for() {
        for changes in 1..=60 {
            assert_eq!(of(changes).script().changes().len(), changes);
        }
    }
}
