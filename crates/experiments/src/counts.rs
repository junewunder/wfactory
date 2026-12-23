use std::collections::BTreeMap;

use serde::Serialize;

use crate::{Arm, Trial, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TrialCounts<'a> {
    pub arm: &'a Arm,
    pub case: Option<&'a str>,
    pub trials: usize,
    pub passes: usize,
    pub fails: usize,
    pub no_verdict: usize,
}

impl TrialCounts<'_> {
    pub fn judged(&self) -> usize {
        self.passes + self.fails
    }
}

pub fn count_trials(trials: &[Trial]) -> Vec<TrialCounts<'_>> {
    let mut rows = BTreeMap::new();
    for trial in trials {
        let arm = &trial.arm;
        for case in [None, Some(trial.case.as_str())] {
            let row = rows.entry((arm, case)).or_insert(TrialCounts {
                arm,
                case,
                trials: 0,
                passes: 0,
                fails: 0,
                no_verdict: 0,
            });
            row.trials += 1;
            match trial.verdict {
                Verdict::Pass => row.passes += 1,
                Verdict::Fail => row.fails += 1,
                Verdict::NoVerdict { .. } => row.no_verdict += 1,
            }
        }
    }
    rows.into_values().collect()
}
