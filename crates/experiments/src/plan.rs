use std::collections::BTreeSet;
use std::num::NonZeroU32;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{Arms, Record, Trial};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error(
        "{title} names no arms: write baseline, changed and repeats under [arms] in its record, or give --baseline-arm, --changed-arm and --repeats to experiment start if it is still open"
    )]
    NoArms { title: String },
    #[error("{title} leaves the arm {key} blank: name it under [arms] in its record")]
    BlankArm { title: String, key: &'static str },
    #[error(
        "{title} has the arm {arm:?} on both sides, so it compares nothing: under [arms] in its record, name the arm without the change as baseline and the arm with it as changed"
    )]
    SameArm { title: String, arm: String },
    #[error("{title} names no cases: write each one in cases in its record")]
    NoCases { title: String },
    #[error("{title} has a blank case: name it in cases in its record, or remove it")]
    BlankCase { title: String },
    #[error(
        "{title} names the case {case:?} twice: remove one from cases in its record, and raise repeats under [arms] to run every case more often"
    )]
    RepeatedCase { title: String, case: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Side {
    Baseline,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedTrial {
    pub case: String,
    pub repeat: NonZeroU32,
    pub side: Side,
    pub arm: String,
}

impl PlannedTrial {
    pub fn is_recorded_by(&self, trial: &Trial) -> bool {
        trial.case == self.case && trial.repeat == self.repeat && trial.arm.name == self.arm
    }
}

impl Record {
    pub fn plan(&self, seed: u64) -> Result<Vec<PlannedTrial>, PlanError> {
        let arms = self.comparable_arms()?;
        self.check_cases()?;
        let mut plan = Vec::new();
        for repeat in (1..=arms.repeats.get()).filter_map(NonZeroU32::new) {
            let mut round: Vec<(Draw, &String)> = self
                .cases
                .iter()
                .map(|case| (Draw::of(seed, repeat, case), case))
                .collect();
            round.sort_unstable();
            for (draw, case) in round {
                plan.extend(draw.sides().map(|side| PlannedTrial {
                    case: case.clone(),
                    repeat,
                    side,
                    arm: arms.on(side).to_owned(),
                }));
            }
        }
        Ok(plan)
    }

    fn comparable_arms(&self) -> Result<&Arms, PlanError> {
        let title = || self.title();
        let arms = self
            .arms
            .as_ref()
            .ok_or_else(|| PlanError::NoArms { title: title() })?;
        for (key, arm) in [("baseline", &arms.baseline), ("changed", &arms.changed)] {
            if arm.trim().is_empty() {
                return Err(PlanError::BlankArm {
                    title: title(),
                    key,
                });
            }
        }
        if arms.baseline.trim() == arms.changed.trim() {
            return Err(PlanError::SameArm {
                title: title(),
                arm: arms.baseline.clone(),
            });
        }
        Ok(arms)
    }

    fn check_cases(&self) -> Result<(), PlanError> {
        let title = || self.title();
        if self.cases.is_empty() {
            return Err(PlanError::NoCases { title: title() });
        }
        let mut seen = BTreeSet::new();
        for case in &self.cases {
            if case.trim().is_empty() {
                return Err(PlanError::BlankCase { title: title() });
            }
            if !seen.insert(case.trim()) {
                return Err(PlanError::RepeatedCase {
                    title: title(),
                    case: case.clone(),
                });
            }
        }
        Ok(())
    }
}

impl Arms {
    fn on(&self, side: Side) -> &str {
        match side {
            Side::Baseline => &self.baseline,
            Side::Changed => &self.changed,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Draw {
    place: [u8; 31],
    coin: u8,
}

impl Draw {
    fn of(seed: u64, repeat: NonZeroU32, case: &str) -> Draw {
        let digest = Sha256::new()
            .chain_update(seed.to_le_bytes())
            .chain_update(repeat.get().to_le_bytes())
            .chain_update(case)
            .finalize();
        let [place @ .., coin]: [u8; 32] = digest.into();
        Draw { place, coin }
    }

    fn sides(&self) -> [Side; 2] {
        if self.coin.is_multiple_of(2) {
            [Side::Baseline, Side::Changed]
        } else {
            [Side::Changed, Side::Baseline]
        }
    }
}
