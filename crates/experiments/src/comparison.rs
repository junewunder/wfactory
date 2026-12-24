use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use strum::{EnumIter, IntoEnumIterator};

use crate::{Arms, FrictionCount, PlanError, Record, Side, Slot, Trial, UsageCount, Verdict};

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
    SetAside,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparedCase {
    pub case: String,
    pub baseline: Vec<Option<Verdict>>,
    pub changed: Vec<Option<Verdict>>,
    pub friction: Option<ComparedFriction>,
    pub compares_cost: bool,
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
        if self.is_too_easy() && self.changed.contains(&None) {
            return Reading::SetAside;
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

    pub fn is_too_easy(&self) -> bool {
        let has_calls_to_save = self
            .friction
            .as_ref()
            .and_then(ComparedFriction::under_the_baseline)
            .is_some_and(|calls| calls > 0);
        every_repeat_passed(&self.baseline) == Some(true)
            && !self.changed.contains(&Some(Verdict::Fail))
            && !has_calls_to_save
            && !self.compares_cost
    }

    fn is_clean(&self) -> bool {
        match self.reading() {
            Reading::Answered(Answer::NoVerdict) | Reading::Noisy | Reading::SetAside => false,
            Reading::Answered(_) => !self.is_too_easy(),
        }
    }

    fn can_still_tell(&self) -> bool {
        self.reading() != Reading::Noisy
            && every_repeat_passed(&self.baseline).is_some()
            && !self.is_too_easy()
    }

    fn is_the_same_under_both(&self) -> bool {
        match self.reading() {
            Reading::Answered(Answer::BothFail) => true,
            Reading::Answered(Answer::BothPass) => {
                self.friction.as_ref().and_then(ComparedFriction::change) == Some(Ordering::Equal)
            }
            _ => false,
        }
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
    pub cost: Option<ComparedCost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ComparedCost {
    pub cases: usize,
    pub baseline: ArmCost,
    pub changed: ArmCost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ArmCost {
    pub usage: UsageCount,
    pub worked_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TooEasy {
    pub passed_every_time: usize,
    pub planned: usize,
    pub left: usize,
    pub fewest: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Summary {
    TooFewCases {
        clean: usize,
        fewest: usize,
    },
    TooEasy(TooEasy),
    NoDifference {
        clean: usize,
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
        if let Some(too_easy) = self.too_easy() {
            return Summary::TooEasy(too_easy);
        }
        let clean = self.clean();
        let unchanged = clean - flipped_to_pass - flipped_to_fail;
        if clean < FEWEST_CLEAN_CASES {
            return Summary::TooFewCases {
                clean,
                fewest: FEWEST_CLEAN_CASES,
            };
        }
        let mut clean_cases = self.cases.iter().filter(|case| case.is_clean());
        if self.cost.is_none() && clean_cases.all(ComparedCase::is_the_same_under_both) {
            return Summary::NoDifference { clean };
        }
        Summary::Compared {
            clean,
            flipped_to_pass,
            flipped_to_fail,
            unchanged,
        }
    }

    pub(crate) fn clean(&self) -> usize {
        self.cases.iter().filter(|case| case.is_clean()).count()
    }

    pub fn too_easy(&self) -> Option<TooEasy> {
        let every_baseline_trial_ran = self.cases.iter().all(|case| !case.baseline.contains(&None));
        let count = |is: fn(&ComparedCase) -> bool| self.cases.iter().filter(|it| is(it)).count();
        let too_easy = TooEasy {
            passed_every_time: count(ComparedCase::is_too_easy),
            planned: self.cases.len(),
            left: count(ComparedCase::can_still_tell),
            fewest: FEWEST_CLEAN_CASES,
        };
        (every_baseline_trial_ran
            && too_easy.passed_every_time > 0
            && too_easy.left < too_easy.fewest)
            .then_some(too_easy)
    }

    pub fn sets_aside(&self, side: Side, case: &str) -> bool {
        side == Side::Changed
            && (self.too_easy().is_some()
                || self.read_as(Reading::SetAside).any(|it| it.case == case))
    }
}

impl std::fmt::Display for TooEasy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let TooEasy {
            passed_every_time,
            planned,
            left,
            fewest,
        } = self;
        write!(
            f,
            "too easy to tell: of the {planned} planned, the baseline arm passed {passed_every_time} every time, where no other arm can do better. Cases left that can show a difference: {left}, and it takes at least {fewest}"
        )
    }
}

impl std::fmt::Display for ArmCost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let UsageCount {
            trials,
            trials_without_usage,
            reported,
        } = self.usage;
        write!(
            f,
            "{reported} tokens, {:#} of work ({trials_without_usage} of {trials} trials reported no usage)",
            SignedDuration::from_millis(self.worked_ms)
        )
    }
}

impl ComparedCost {
    pub fn lines(&self) -> [String; 3] {
        [
            format!(
                "cost and time where both arms passed, cases: {}",
                self.cases
            ),
            format!("  baseline: {}", self.baseline),
            format!("  changed: {}", self.changed),
        ]
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Summary::TooFewCases { clean, fewest } => write!(
                f,
                "too few cases to say: {clean} clean, and it takes at least {fewest}"
            ),
            Summary::TooEasy(too_easy) => write!(f, "{too_easy}"),
            Summary::NoDifference { clean } => write!(
                f,
                "no difference: the baseline arm had room to do better on all {clean} clean cases, and the changed arm did neither better nor worse on any"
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
        let cases: Vec<ComparedCase> = self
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
                    compares_cost: arms.compare_cost_and_time,
                }
            })
            .collect();
        let cost = arms.compare_cost_and_time.then(|| {
            let both_passed: Vec<&str> = cases
                .iter()
                .filter(|case| case.reading() == Reading::Answered(Answer::BothPass))
                .map(|case| case.case.as_str())
                .collect();
            let of = |side| {
                let ran: Vec<&Trial> = both_passed
                    .iter()
                    .flat_map(|case| recorded(case, side))
                    .flatten()
                    .collect();
                ArmCost {
                    usage: UsageCount::of(ran.iter().copied()),
                    worked_ms: ran
                        .iter()
                        .map(|trial| trial.worked().as_millis() as i64)
                        .sum(),
                }
            };
            ComparedCost {
                cases: both_passed.len(),
                baseline: of(Side::Baseline),
                changed: of(Side::Changed),
            }
        });
        Ok(Comparison { cases, cost })
    }

    pub(crate) fn sets_aside(&self, slot: &Slot, trials: &[Trial]) -> Option<Option<TooEasy>> {
        let arms = self.arms.as_ref()?;
        let comparison = self.compare(trials).ok()?;
        (slot.arm.name == arms.changed && comparison.sets_aside(Side::Changed, &slot.case))
            .then(|| comparison.too_easy())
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
