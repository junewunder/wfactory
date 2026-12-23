use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Arm, Record, Trial, TrialError, Trials, Usage, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCount {
    pub used: usize,
    pub budget: Option<usize>,
}

impl Trials {
    pub fn session_count(&self, record: &Record) -> Result<SessionCount, TrialError> {
        let used = self
            .of_experiment(record.id())?
            .iter()
            .flat_map(|trial| &trial.sessions)
            .collect::<BTreeSet<_>>()
            .len();
        Ok(SessionCount {
            used,
            budget: record.session_budget.map(|budget| budget.get() as usize),
        })
    }

    pub fn starts_another(&self, record: &Record) -> Result<(), TrialError> {
        let count = self.session_count(record)?;
        if count.sessions_left() == Some(0) {
            return Err(TrialError::BudgetUsedUp {
                id: record.id(),
                title: record.title(),
                count,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UsageCount {
    pub trials: usize,
    pub trials_without_usage: usize,
    #[serde(flatten)]
    pub reported: Usage,
}

impl UsageCount {
    pub fn of(trials: &[Trial]) -> UsageCount {
        let mut reported = Usage::UNREPORTED;
        for trial in trials {
            reported += trial.usage;
        }
        UsageCount {
            trials: trials.len(),
            trials_without_usage: trials
                .iter()
                .filter(|trial| trial.usage.is_unreported())
                .count(),
            reported,
        }
    }
}

impl SessionCount {
    pub fn sessions_left(&self) -> Option<usize> {
        self.budget.map(|budget| budget.saturating_sub(self.used))
    }

    pub fn over_budget(&self) -> bool {
        self.budget.is_some_and(|budget| self.used > budget)
    }
}

impl std::fmt::Display for SessionCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.budget {
            Some(budget) => write!(f, "{} of {budget} sessions", self.used)?,
            None => write!(f, "{} sessions", self.used)?,
        }
        if self.over_budget() {
            f.write_str(" (over budget)")?;
        }
        Ok(())
    }
}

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
