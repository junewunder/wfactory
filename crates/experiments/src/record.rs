use std::num::NonZeroU32;

use machines::experiment::State;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString, IntoEnumIterator};

use crate::decisions::is_supported;
use crate::files::Filed;
use crate::id::OfExperiments;
use crate::problem::ways_to_change_design;
use crate::{ArmCounts, EarlierClosing, GUIDANCE, Goal, Id, TooEasy};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub(crate) id: Id,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former_names: Vec<String>,
    #[serde(with = "status")]
    pub(crate) status: State,
    pub goal: Goal,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_budget: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trial_counts: Vec<ArmCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sessions_used: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::UsageCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) too_easy: Option<TooEasy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) design_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_closings: Vec<EarlierClosing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arms: Option<Arms>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parent {
    pub id: Id,
    pub relation: Relation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Relation {
    Extends,
    Reproduces,
    Contradicts,
    Replaces,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Display, EnumString, EnumIter,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Outcome {
    Supported,
    Refuted,
    Inconclusive,
    Abandoned,
}

impl Outcome {
    pub fn all() -> impl Iterator<Item = Outcome> {
        Outcome::iter()
    }

    #[must_use]
    pub fn choices() -> String {
        let all: Vec<String> = Outcome::all().map(|outcome| outcome.to_string()).collect();
        all.join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arms {
    pub baseline: String,
    pub changed: String,
    pub repeats: NonZeroU32,
    #[serde(default)]
    pub compare_whole_arms: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compare_cost_and_time: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cases_flipped_to_fail: Option<u32>,
}

impl Filed for Record {
    type Kind = OfExperiments;
    const GUIDANCE_WHEN_NEW: &'static str = GUIDANCE;

    fn id(&self) -> Id {
        self.id
    }
}

impl Record {
    pub fn id(&self) -> Id {
        self.id
    }

    pub fn status(&self) -> State {
        self.status
    }

    pub fn title(&self) -> String {
        format!("{} ({})", self.name, self.id)
    }

    pub fn standing(&self) -> String {
        match (self.status, self.outcome) {
            (State::Closed, Some(outcome)) => format!("{} as {outcome}", State::Closed),
            (status, _) => status.to_string(),
        }
    }

    pub(crate) fn standing_and_why(&self) -> String {
        match self.too_easy {
            Some(why) => format!("{} ({why})", self.standing()),
            None => self.standing(),
        }
    }

    #[must_use]
    pub fn ways_to_change_design(&self) -> String {
        ways_to_change_design(self.id, self.status)
    }

    pub fn evaluates(&self, case: &str, arm: &str) -> bool {
        self.names_case(case) && self.names_arm(arm)
    }

    pub fn names_case(&self, case: &str) -> bool {
        self.cases.iter().any(|named| named == case)
    }

    fn names_arm(&self, arm: &str) -> bool {
        self.arms
            .as_ref()
            .is_some_and(|arms| arms.baseline == arm || arms.changed == arm)
    }

    pub(crate) fn replaces(&self) -> Option<Id> {
        self.parent_by(Relation::Replaces)
    }

    pub(crate) fn has_contradicted(&self) -> Option<Id> {
        self.parent_by(Relation::Contradicts)
            .filter(|_| is_supported(self))
    }

    fn parent_by(&self, relation: Relation) -> Option<Id> {
        self.parent
            .as_ref()
            .filter(|parent| parent.relation == relation)
            .map(|parent| parent.id)
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.name).chain(&self.former_names)
    }
}

pub(crate) fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

mod status {
    use machines::experiment::State;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};
    use strum::IntoEnumIterator;

    pub fn serialize<S: Serializer>(status: &State, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(status)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(|_| {
            let known: Vec<String> = State::iter().map(|state| state.to_string()).collect();
            D::Error::custom(format!(
                "{text:?} is no status: write one of {}",
                known.join(", ")
            ))
        })
    }
}
