use std::num::NonZeroU32;
use std::ops::AddAssign;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Id;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trial {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment: Option<Id>,
    pub case: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_fingerprint: Option<String>,
    pub arm: Arm,
    pub repeat: NonZeroU32,
    pub worker: Worker,
    pub factory_build: String,
    pub sessions: Vec<String>,
    pub started: Timestamp,
    pub ended: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_for_room_ms: Option<i64>,
    pub ending: Ending,
    pub verdict: Verdict,
    #[serde(default, skip_serializing_if = "Usage::is_unreported")]
    pub usage: Usage,
    pub evidence: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub facts: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    pub name: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub case: String,
    pub arm: Arm,
    pub repeat: NonZeroU32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scripted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ending {
    pub how: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrictionCount {
    #[serde(rename = "friction_calls", default)]
    pub matching: Option<u64>,
    #[serde(rename = "worker_calls", default)]
    pub calls: Option<u64>,
}

impl FrictionCount {
    pub const UNKNOWN: FrictionCount = FrictionCount {
        matching: None,
        calls: None,
    };

    pub fn facts(self) -> Result<Map<String, Value>, serde_json::Error> {
        serde_json::from_value(serde_json::to_value(self)?)
    }
}

impl std::fmt::Display for FrictionCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if *self == FrictionCount::UNKNOWN {
            return f.write_str("unknown");
        }
        let known =
            |count: Option<u64>| count.map_or_else(|| "unknown".to_owned(), |it| it.to_string());
        write!(f, "{} of {}", known(self.matching), known(self.calls))
    }
}

impl Trial {
    pub fn friction_count(&self) -> FrictionCount {
        FrictionCount::deserialize(&self.facts).unwrap_or(FrictionCount::UNKNOWN)
    }

    pub fn waited_for_room(&self) -> Option<SignedDuration> {
        self.waited_for_room_ms.map(SignedDuration::from_millis)
    }

    pub fn worked(&self) -> SignedDuration {
        self.ended.duration_since(self.started) - self.waited_for_room().unwrap_or_default()
    }

    pub fn has_a_model_worker(&self) -> bool {
        !self.worker.scripted
    }

    pub fn slot(&self) -> Slot {
        Slot {
            case: self.case.clone(),
            arm: self.arm.clone(),
            repeat: self.repeat,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

impl Usage {
    pub const UNREPORTED: Usage = Usage {
        input_tokens: None,
        cached_input_tokens: None,
        output_tokens: None,
    };

    pub fn is_unreported(&self) -> bool {
        *self == Usage::UNREPORTED
    }
}

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let known = |tokens: Option<u64>| {
            tokens.map_or_else(|| "unknown".to_owned(), |sum| sum.to_string())
        };
        write!(
            f,
            "{} in, {} cached, {} out",
            known(self.input_tokens),
            known(self.cached_input_tokens),
            known(self.output_tokens)
        )
    }
}

impl AddAssign for Usage {
    fn add_assign(&mut self, other: Usage) {
        let sum_of_reported = |left: Option<u64>, right: Option<u64>| {
            left.into_iter().chain(right).reduce(u64::saturating_add)
        };
        self.input_tokens = sum_of_reported(self.input_tokens, other.input_tokens);
        self.cached_input_tokens =
            sum_of_reported(self.cached_input_tokens, other.cached_input_tokens);
        self.output_tokens = sum_of_reported(self.output_tokens, other.output_tokens);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WrittenVerdict", into = "WrittenVerdict")]
pub enum Verdict {
    Pass,
    Fail,
    NoVerdict { reason: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Is {
    Pass,
    Fail,
    NoVerdict,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenVerdict {
    is: Is,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("a pass or a fail takes no reason: put it in the facts, or say no_verdict")]
struct ReasonForAVerdict;

impl TryFrom<WrittenVerdict> for Verdict {
    type Error = ReasonForAVerdict;

    fn try_from(written: WrittenVerdict) -> Result<Verdict, ReasonForAVerdict> {
        match (written.is, written.reason) {
            (Is::Pass, None) => Ok(Verdict::Pass),
            (Is::Fail, None) => Ok(Verdict::Fail),
            (Is::Pass | Is::Fail, Some(_)) => Err(ReasonForAVerdict),
            (Is::NoVerdict, reason) => Ok(Verdict::NoVerdict {
                reason: reason.unwrap_or_default(),
            }),
        }
    }
}

impl From<Verdict> for WrittenVerdict {
    fn from(verdict: Verdict) -> WrittenVerdict {
        let (is, reason) = match verdict {
            Verdict::Pass => (Is::Pass, None),
            Verdict::Fail => (Is::Fail, None),
            Verdict::NoVerdict { reason } => (Is::NoVerdict, Some(reason)),
        };
        WrittenVerdict { is, reason }
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Verdict::Pass => f.write_str("pass"),
            Verdict::Fail => f.write_str("fail"),
            Verdict::NoVerdict { reason } => write!(f, "no verdict: {reason}"),
        }
    }
}
