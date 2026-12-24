use std::num::NonZeroU32;

use strum::{EnumMessage, IntoStaticStr};

use crate::{Arms, Record};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Design {
    pub baseline: Option<String>,
    pub change: Option<String>,
    pub session_budget: Option<u32>,
    pub stop_rule: Option<String>,
    pub cases: Vec<String>,
    pub baseline_arm: Option<String>,
    pub changed_arm: Option<String>,
    pub repeats: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoStaticStr, EnumMessage)]
pub enum Lack {
    #[strum(serialize = "--baseline", message = "what the change is compared with")]
    Baseline,
    #[strum(serialize = "--change", message = "the one thing that differs")]
    Change,
    #[strum(
        serialize = "--session-budget",
        message = "how many sessions it may spend, above zero"
    )]
    SessionBudget,
    #[strum(serialize = "--stop-rule", message = "when to stop")]
    StopRule,
    #[strum(serialize = "--case", message = "each case in words, none blank")]
    Case,
    #[strum(
        serialize = "--baseline-arm",
        message = "the arm that runs without the change"
    )]
    BaselineArm,
    #[strum(
        serialize = "--changed-arm",
        message = "the arm that runs with the change"
    )]
    ChangedArm,
    #[strum(
        serialize = "--repeats",
        message = "how often each arm runs each case, above zero"
    )]
    Repeats,
}

impl Lack {
    pub fn flag(self) -> &'static str {
        self.into()
    }
}

pub(crate) fn listed(lacks: &[Lack]) -> String {
    lacks
        .iter()
        .map(|lack| {
            format!(
                "{} ({})",
                lack.flag(),
                lack.get_message().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn stated(text: Option<&String>) -> bool {
    text.is_some_and(|text| !is_blank(text))
}

fn overwrite(kept: &mut Option<String>, given: Option<String>) {
    if let Some(given) = given {
        *kept = Some(given.trim().to_owned());
    }
}

impl Design {
    pub(crate) fn write_to(self, record: &mut Record) -> Vec<Lack> {
        overwrite(&mut record.baseline, self.baseline);
        overwrite(&mut record.change, self.change);
        overwrite(&mut record.stop_rule, self.stop_rule);
        if let Some(budget) = self.session_budget {
            record.session_budget = NonZeroU32::new(budget);
        }
        if !self.cases.is_empty() {
            record.cases = self
                .cases
                .iter()
                .map(|case| case.trim().to_owned())
                .collect();
        }
        let mut lacks = lacks(record);
        if self.baseline_arm.is_none() && self.changed_arm.is_none() && self.repeats.is_none() {
            return lacks;
        }
        lacks.retain(|lack| !matches!(lack, Lack::BaselineArm | Lack::ChangedArm));
        let kept = record.arms.as_ref();
        let mut baseline = kept.map(|arms| arms.baseline.clone());
        let mut changed = kept.map(|arms| arms.changed.clone());
        overwrite(&mut baseline, self.baseline_arm);
        overwrite(&mut changed, self.changed_arm);
        let repeats = match self.repeats {
            Some(repeats) => NonZeroU32::new(repeats),
            None => kept.map(|arms| arms.repeats),
        };
        let baseline = baseline.filter(|arm| !is_blank(arm));
        let changed = changed.filter(|arm| !is_blank(arm));
        for (is_there, lack) in [
            (baseline.is_some(), Lack::BaselineArm),
            (changed.is_some(), Lack::ChangedArm),
            (repeats.is_some(), Lack::Repeats),
        ] {
            if !is_there {
                lacks.push(lack);
            }
        }
        if let (Some(baseline), Some(changed), Some(repeats)) = (baseline, changed, repeats) {
            record.arms = Some(Arms {
                baseline,
                changed,
                repeats,
                compare_whole_arms: kept.is_some_and(|arms| arms.compare_whole_arms),
                compare_cost_and_time: kept.is_some_and(|arms| arms.compare_cost_and_time),
                max_cases_flipped_to_fail: kept.and_then(|arms| arms.max_cases_flipped_to_fail),
            });
        }
        lacks
    }
}

pub(crate) fn lacks(record: &Record) -> Vec<Lack> {
    let arm_is_stated =
        |arm: fn(&Arms) -> &String| record.arms.as_ref().is_none_or(|arms| !is_blank(arm(arms)));
    [
        (stated(record.baseline.as_ref()), Lack::Baseline),
        (stated(record.change.as_ref()), Lack::Change),
        (record.session_budget.is_some(), Lack::SessionBudget),
        (stated(record.stop_rule.as_ref()), Lack::StopRule),
        (!record.cases.iter().any(|case| is_blank(case)), Lack::Case),
        (arm_is_stated(|arms| &arms.baseline), Lack::BaselineArm),
        (arm_is_stated(|arms| &arms.changed), Lack::ChangedArm),
    ]
    .into_iter()
    .filter(|(is_there, _)| !is_there)
    .map(|(_, lack)| lack)
    .collect()
}
