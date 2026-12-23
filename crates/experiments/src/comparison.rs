use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use serde::Serialize;
use strum::{EnumIter, IntoEnumIterator};

use crate::{Arms, FrictionCount, PlanError, Record, Side, Trial, Verdict};

pub const FEWEST_CLEAN_CASES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompareError {
    #[error(transparent)]
    Design(#[from] PlanError),
    #[error(
        "the {side} arm {arm} changed while {title} ran: its trials were recorded under the fingerprints {}, which are different arms, so they are not compared as one. Run experiment new for an experiment that replaces this one, and keep the arm as it is until every trial has run", fingerprints.join(", ")
    )]
    ArmChanged {
        title: String,
        side: Side,
        arm: String,
        fingerprints: Vec<String>,
    },
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, strum::Display, EnumIter,
)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    #[strum(to_string = "both pass")]
    BothPass,
    #[strum(to_string = "both fail")]
    BothFail,
    #[strum(to_string = "flipped to pass")]
    FlippedToPass,
    #[strum(to_string = "flipped to fail")]
    FlippedToFail,
    #[strum(to_string = "no verdict")]
    NoVerdict,
}

impl Answer {
    pub fn all() -> impl Iterator<Item = Answer> {
        Answer::iter()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    Answered(Answer),
    Noisy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparedCase {
    pub case: String,
    pub baseline: Vec<Option<Verdict>>,
    pub changed: Vec<Option<Verdict>>,
    pub friction: Option<ComparedFriction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComparedFriction {
    pub name: String,
    pub baseline: Vec<Option<FrictionCount>>,
    pub changed: Vec<Option<FrictionCount>>,
}

impl ComparedCase {
    pub fn reading(&self) -> Reading {
        let gave = |verdict| self.baseline.contains(&Some(verdict));
        if gave(Verdict::Pass) && gave(Verdict::Fail) {
            return Reading::Noisy;
        }
        let answer = match (
            every_repeat_passed(&self.baseline),
            every_repeat_passed(&self.changed),
        ) {
            (Some(true), Some(true)) => Answer::BothPass,
            (Some(false), Some(false)) => Answer::BothFail,
            (Some(false), Some(true)) => Answer::FlippedToPass,
            (Some(true), Some(false)) => Answer::FlippedToFail,
            (None, _) | (_, None) => Answer::NoVerdict,
        };
        Reading::Answered(answer)
    }
}

fn every_repeat_passed(verdicts: &[Option<Verdict>]) -> Option<bool> {
    verdicts
        .iter()
        .try_fold(true, |passed, verdict| match verdict.as_ref()? {
            Verdict::Pass => Some(passed),
            Verdict::Fail => Some(false),
            Verdict::NoVerdict { .. } => None,
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub cases: Vec<ComparedCase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Summary {
    TooFewCases {
        clean: usize,
        fewest: usize,
    },
    Compared {
        clean: usize,
        flipped_to_pass: usize,
        flipped_to_fail: usize,
        unchanged: usize,
    },
}

impl Comparison {
    pub fn read_as(&self, reading: Reading) -> impl Iterator<Item = &ComparedCase> {
        self.cases
            .iter()
            .filter(move |case| case.reading() == reading)
    }

    pub fn count(&self, answer: Answer) -> usize {
        self.read_as(Reading::Answered(answer)).count()
    }

    pub fn counts(&self) -> BTreeMap<Answer, usize> {
        Answer::all()
            .map(|answer| (answer, self.count(answer)))
            .collect()
    }

    pub fn summary(&self) -> Summary {
        let flipped_to_pass = self.count(Answer::FlippedToPass);
        let flipped_to_fail = self.count(Answer::FlippedToFail);
        let unchanged = self.count(Answer::BothPass) + self.count(Answer::BothFail);
        let clean = flipped_to_pass + flipped_to_fail + unchanged;
        if clean < FEWEST_CLEAN_CASES {
            return Summary::TooFewCases {
                clean,
                fewest: FEWEST_CLEAN_CASES,
            };
        }
        Summary::Compared {
            clean,
            flipped_to_pass,
            flipped_to_fail,
            unchanged,
        }
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Summary::TooFewCases { clean, fewest } => write!(
                f,
                "too few cases to say: {clean} clean, and it takes at least {fewest}"
            ),
            Summary::Compared {
                clean,
                flipped_to_pass,
                flipped_to_fail,
                unchanged,
            } => write!(
                f,
                "of {clean} clean cases, {flipped_to_pass} flipped to pass, {flipped_to_fail} flipped to fail and {unchanged} did not change"
            ),
        }
    }
}

impl Record {
    pub fn compare(&self, trials: &[Trial]) -> Result<Comparison, CompareError> {
        let arms = self.comparable()?;
        for side in [Side::Baseline, Side::Changed] {
            self.refuse_a_changed_arm(arms, side, trials)?;
        }
        let recorded = |case: &str, side| -> Vec<Option<&Trial>> {
            repeats(arms)
                .map(|repeat| {
                    trials.iter().find(|trial| {
                        trial.case == case
                            && trial.repeat == repeat
                            && trial.arm.name == arms.on(side)
                    })
                })
                .collect()
        };
        let cases = self
            .cases
            .iter()
            .map(|case| {
                let baseline = recorded(case, Side::Baseline);
                let changed = recorded(case, Side::Changed);
                ComparedCase {
                    case: case.clone(),
                    friction: self.friction.as_ref().map(|name| ComparedFriction {
                        name: name.clone(),
                        baseline: friction_counts(&baseline),
                        changed: friction_counts(&changed),
                    }),
                    baseline: verdicts(&baseline),
                    changed: verdicts(&changed),
                }
            })
            .collect();
        Ok(Comparison { cases })
    }

    fn refuse_a_changed_arm(
        &self,
        arms: &Arms,
        side: Side,
        trials: &[Trial],
    ) -> Result<(), CompareError> {
        let arm = arms.on(side);
        let fingerprints: BTreeSet<&String> = trials
            .iter()
            .filter(|trial| {
                trial.arm.name == arm
                    && trial.repeat <= arms.repeats
                    && self.cases.contains(&trial.case)
            })
            .map(|trial| &trial.arm.fingerprint)
            .collect();
        if fingerprints.len() <= 1 {
            return Ok(());
        }
        Err(CompareError::ArmChanged {
            title: self.title(),
            side,
            arm: arm.to_owned(),
            fingerprints: fingerprints.into_iter().cloned().collect(),
        })
    }
}

fn verdicts(trials: &[Option<&Trial>]) -> Vec<Option<Verdict>> {
    trials
        .iter()
        .map(|trial| trial.map(|trial| trial.verdict.clone()))
        .collect()
}

fn friction_counts(trials: &[Option<&Trial>]) -> Vec<Option<FrictionCount>> {
    trials
        .iter()
        .map(|trial| trial.map(Trial::friction_count))
        .collect()
}

fn repeats(arms: &Arms) -> impl Iterator<Item = NonZeroU32> {
    (1..=arms.repeats.get()).filter_map(NonZeroU32::new)
}
