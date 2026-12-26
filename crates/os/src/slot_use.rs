use std::fmt::Display;

use serde::{Deserialize, Serialize};

use crate::JobName;

pub const HOLDS_ENV: &str = "WF_HOLDS";
pub const INSIDE_HOLD_ENV: &str = "WF_INSIDE_HOLD";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldFor {
    pub pid: u32,
    pub program: String,
    pub why: String,
}

impl Display for HeldFor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "process {} ({}): {}", self.pid, self.program, self.why)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotUse {
    #[default]
    WhileItRuns,
    Holds(HeldFor),
    Inside(JobName),
}

impl SlotUse {
    pub(crate) fn env(&self) -> Option<(String, String)> {
        match self {
            SlotUse::WhileItRuns => None,
            SlotUse::Holds(held) => {
                let text = serde_json::to_string(held).ok()?;
                Some((HOLDS_ENV.to_owned(), to_hex(&text)))
            }
            SlotUse::Inside(hold) => Some((INSIDE_HOLD_ENV.to_owned(), hold.to_string())),
        }
    }

    pub(crate) fn of_env<'e>(entry: impl Fn(&str) -> Option<&'e str>) -> SlotUse {
        let holds = entry(HOLDS_ENV)
            .and_then(from_hex)
            .and_then(|text| serde_json::from_slice(&text).ok())
            .map(SlotUse::Holds);
        let inside = || {
            entry(INSIDE_HOLD_ENV)
                .and_then(|name| JobName::new(name).ok())
                .map(SlotUse::Inside)
        };
        holds.or_else(inside).unwrap_or_default()
    }
}

fn to_hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{HOLDS_ENV, HeldFor, SlotUse};
    use crate::JobName;

    #[test]
    fn what_a_job_does_with_its_slots_reads_back_whatever_the_reason_holds() {
        let held = |why: &str| {
            SlotUse::Holds(HeldFor {
                pid: 7,
                program: String::from("agent"),
                why: why.to_owned(),
            })
        };
        for slot_use in [
            SlotUse::WhileItRuns,
            SlotUse::Inside(JobName::new("wf-1-4").unwrap()),
            held("taps through the \"log in\" page"),
            held("a=b\n$HOME \\ 'é'"),
        ] {
            let env = slot_use.env();
            let entry = |key: &str| {
                env.as_ref()
                    .filter(|(name, _)| name == key)
                    .map(|(_, value)| value.as_str())
            };
            assert_eq!(SlotUse::of_env(entry), slot_use);
        }
        let garbled = |key: &str| (key == HOLDS_ENV).then_some("7bz");
        assert_eq!(SlotUse::of_env(garbled), SlotUse::WhileItRuns);
    }
}
