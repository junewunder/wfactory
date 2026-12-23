use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use strum::{Display, EnumIter, EnumString};

const FINGERPRINT_BYTES: usize = 8;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    Display,
    EnumIter,
    EnumString,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Pinned {
    GroundRules,
    AgentsMd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rewording {
    pub text: Pinned,
    pub fingerprint_before: String,
    pub fingerprint_after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} names no change to a pinned text: write ground-rules or agents-md, then = and the text's fingerprints as BEFORE..AFTER, as the pinned texts step of cargo xtask check prints them"
)]
pub struct BadRewording(String);

impl Pinned {
    pub const fn path(self) -> &'static str {
        match self {
            Pinned::GroundRules => "crates/harness/src/rules.rs",
            Pinned::AgentsMd => "AGENTS.md",
        }
    }

    pub fn fingerprint(text: &str) -> String {
        Sha256::digest(text)
            .iter()
            .take(FINGERPRINT_BYTES)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

impl Rewording {
    pub(crate) fn is_blank(&self) -> bool {
        [&self.fingerprint_before, &self.fingerprint_after]
            .iter()
            .any(|fingerprint| fingerprint.trim().is_empty())
    }
}

impl std::fmt::Display for Rewording {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}={}..{}",
            self.text, self.fingerprint_before, self.fingerprint_after
        )
    }
}

impl FromStr for Rewording {
    type Err = BadRewording;

    fn from_str(given: &str) -> Result<Rewording, BadRewording> {
        given
            .split_once('=')
            .and_then(|(text, change)| {
                let (before, after) = change.split_once("..")?;
                Some(Rewording {
                    text: text.parse().ok()?,
                    fingerprint_before: before.to_owned(),
                    fingerprint_after: after.to_owned(),
                })
            })
            .filter(|rewording| !rewording.is_blank())
            .ok_or_else(|| BadRewording(given.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{Pinned, Rewording};

    #[test]
    fn a_rewording_reads_as_it_is_written() {
        for text in Pinned::iter() {
            let written = format!("{text}=made-up-old..made-up-new");
            let read: Rewording = written.parse().unwrap();
            assert_eq!((read.text, read.to_string()), (text, written));
        }
        for other in [
            "",
            "agents-md",
            "agents-md=made-up-old",
            "agents-md=..made-up-new",
            "agents-md=made-up-old..",
            "AGENTS.md=made-up-old..made-up-new",
        ] {
            let refused = other.parse::<Rewording>().unwrap_err().to_string();
            assert!(refused.contains("BEFORE..AFTER"), "{refused}");
        }
    }

    #[test]
    fn any_change_to_a_text_changes_its_fingerprint() {
        let fingerprint = Pinned::fingerprint("Be kind.\n");
        assert_eq!(fingerprint.len(), 16);
        for other in ["Be kind.", "Be kind.\n\n", "be kind.\n"] {
            assert_ne!(Pinned::fingerprint(other), fingerprint, "{other:?}");
        }
    }
}
