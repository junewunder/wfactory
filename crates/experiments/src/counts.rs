use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Arm, Record, Slot, State, Trial, TrialError, Trials, Usage, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCount {
    pub used: usize,
    pub budget: Option<usize>,
}

impl Trials {
    pub fn session_count(&self, record: &Record) -> Result<SessionCount, TrialError> {
        let used = if record.status() == State::Closed {
            record.sessions_used.unwrap_or_default()
        } else {
            distinct_sessions(&self.of_experiment(record.id())?)
        };
        Ok(SessionCount {
            used,
            budget: record.session_budget.map(|budget| budget.get() as usize),
        })
    }

    pub fn starts_another(&self, record: &Record, slot: &Slot) -> Result<(), TrialError> {
        if let Some(too_easy) = record.sets_aside(slot, &self.of_experiment(record.id())?) {
            return Err(TrialError::SetAside {
                id: record.id(),
                title: record.title(),
                case: slot.case.clone(),
                why: too_easy.map_or_else(
                    || String::from("the baseline arm passed it every time, so no other arm can do better on it"),
                    |too_easy| format!("its cases are {too_easy}"),
                ),
            });
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageCount {
    pub trials: usize,
    pub trials_without_usage: usize,
    #[serde(flatten)]
    pub reported: Usage,
}

impl UsageCount {
    pub fn of<'a>(trials: impl IntoIterator<Item = &'a Trial>) -> UsageCount {
        let mut count = UsageCount {
            trials: 0,
            trials_without_usage: 0,
            reported: Usage::UNREPORTED,
        };
        for trial in trials {
            count.trials += 1;
            count.trials_without_usage += usize::from(trial.usage.is_unreported());
            count.reported += trial.usage;
        }
        count
    }
}

pub(crate) fn distinct_sessions(trials: &[Trial]) -> usize {
    trials
        .iter()
        .flat_map(|trial| &trial.sessions)
        .collect::<BTreeSet<_>>()
        .len()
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
            let (row, sessions) = rows.entry((arm, case)).or_insert((
                TrialCounts {
                    arm,
                    case,
                    trials: 0,
                    passes: 0,
                    fails: 0,
                    no_verdict: 0,
                    sessions: 0,
                },
                BTreeSet::<&String>::new(),
            ));
            row.trials += 1;
            sessions.extend(&trial.sessions);
            match trial.verdict {
                Verdict::Pass => row.passes += 1,
                Verdict::Fail => row.fails += 1,
                Verdict::NoVerdict { .. } => row.no_verdict += 1,
            }
        }
    }
    rows.into_values()
        .map(|(row, sessions)| TrialCounts {
            sessions: sessions.len(),
            ..row
        })
        .collect()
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
