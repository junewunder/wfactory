use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Arm, Trial, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TrialCounts<'a> {
    pub arm: &'a Arm,
    pub case: Option<&'a str>,
    pub trials: usize,
    pub passes: usize,
    pub fails: usize,
    pub no_verdict: usize,
    #[serde(skip)]
    pub sessions: usize,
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
                sessions: 0,
            });
            row.trials += 1;
            row.sessions += trial.sessions.len();
            match trial.verdict {
                Verdict::Pass => row.passes += 1,
                Verdict::Fail => row.fails += 1,
                Verdict::NoVerdict { .. } => row.no_verdict += 1,
            }
        }
    }
    rows.into_values().collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmCounts {
    pub arm: String,
    pub trials: usize,
    pub passes: usize,
    pub fails: usize,
    pub no_verdict: usize,
    pub sessions: usize,
}

impl ArmCounts {
    pub(crate) fn adds_up(&self) -> bool {
        self.passes
            .checked_add(self.fails)
            .and_then(|judged| judged.checked_add(self.no_verdict))
            == Some(self.trials)
    }
}

pub(crate) fn arm_totals(trials: &[Trial]) -> Vec<ArmCounts> {
    count_trials(trials)
        .into_iter()
        .filter(|row| row.case.is_none())
        .map(|row| ArmCounts {
            arm: row.arm.name.clone(),
            trials: row.trials,
            passes: row.passes,
            fails: row.fails,
            no_verdict: row.no_verdict,
            sessions: row.sessions,
        })
        .collect()
}
