use std::collections::BTreeSet;
use std::num::NonZeroU32;

use machines::experiment::State;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::problem::ways_to_change_design;
use crate::{Arms, Id, Record, Slot, Trial};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{title} {flaw}{}", self.remedy())]
pub struct PlanError {
    id: Id,
    title: String,
    status: State,
    flaw: Flaw,
}

impl PlanError {
    fn remedy(&self) -> String {
        let PlanError {
            id, status, flaw, ..
        } = self;
        let fix = flaw.fix();
        match status {
            State::Open => format!(": {fix}"),
            State::Running | State::Closed => format!(
                ", and it is {status}, so its design cannot be corrected in place. {} The correction to make there: {fix}",
                ways_to_change_design(*id, *status)
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum Flaw {
    #[error("names no arms")]
    NoArms,
    #[error("leaves the arm {key} blank")]
    BlankArm { key: &'static str },
    #[error("has the arm {arm:?} on both sides, so it compares nothing")]
    SameArm { arm: String },
    #[error("names no cases")]
    NoCases,
    #[error("has a blank case")]
    BlankCase,
    #[error("names the case {case:?} twice")]
    RepeatedCase { case: String },
}

impl Flaw {
    fn fix(&self) -> &'static str {
        match self {
            Flaw::NoArms => {
                "write baseline, changed and repeats under [arms] in its record, or give --baseline-arm, --changed-arm and --repeats to experiment start"
            }
            Flaw::BlankArm { .. } => "name it under [arms] in its record",
            Flaw::SameArm { .. } => {
                "under [arms] in its record, name the arm without the change as baseline and the arm with it as changed"
            }
            Flaw::NoCases => "write each one in cases in its record",
            Flaw::BlankCase => "name it in cases in its record, or remove it",
            Flaw::RepeatedCase { .. } => {
                "remove one from cases in its record, and raise repeats under [arms] to run every case more often"
            }
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, strum::Display,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Side {
    Baseline,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTrial {
    pub case: String,
    pub repeat: NonZeroU32,
    pub side: Side,
    pub arm: String,
}

impl PlannedTrial {
    pub fn is_recorded_by(&self, trial: &Trial) -> bool {
        self.takes(&trial.slot())
    }

    pub fn takes(&self, slot: &Slot) -> bool {
        slot.case == self.case && slot.repeat == self.repeat && slot.arm.name == self.arm
    }
}

impl Record {
    pub fn plan(&self, seed: u64) -> Result<Vec<PlannedTrial>, PlanError> {
        let arms = self.comparable()?;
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

    pub(crate) fn comparable(&self) -> Result<&Arms, PlanError> {
        self.comparable_arms()
            .and_then(|arms| self.check_cases().map(|()| arms))
            .map_err(|flaw| PlanError {
                id: self.id,
                title: self.title(),
                status: self.status,
                flaw,
            })
    }

    fn comparable_arms(&self) -> Result<&Arms, Flaw> {
        let arms = self.arms.as_ref().ok_or(Flaw::NoArms)?;
        for (key, arm) in [("baseline", &arms.baseline), ("changed", &arms.changed)] {
            if arm.trim().is_empty() {
                return Err(Flaw::BlankArm { key });
            }
        }
        if arms.baseline.trim() == arms.changed.trim() {
            return Err(Flaw::SameArm {
                arm: arms.baseline.clone(),
            });
        }
        Ok(arms)
    }

    fn check_cases(&self) -> Result<(), Flaw> {
        if self.cases.is_empty() {
            return Err(Flaw::NoCases);
        }
        let mut seen = BTreeSet::new();
        for case in &self.cases {
            if case.trim().is_empty() {
                return Err(Flaw::BlankCase);
            }
            if !seen.insert(case.trim()) {
                return Err(Flaw::RepeatedCase { case: case.clone() });
            }
        }
        Ok(())
    }
}

impl Arms {
    pub(crate) fn on(&self, side: Side) -> &str {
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
