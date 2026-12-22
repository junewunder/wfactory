use std::path::Path;

use anyhow::{Context, ensure};
use jiff::SignedDuration;
use serde::Deserialize;

use crate::materialize::CASES_DIR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Split {
    Development,
    HeldOut,
}

impl Split {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Split::Development => "development",
            Split::HeldOut => "held-out",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) title: String,
    pub(crate) unit: String,
    pub(crate) attempt: u32,
    pub(crate) base: String,
    pub(crate) landed: String,
    pub(crate) split: Split,
    pub(crate) sealed_check: Option<SealedCheck>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealedCheck {
    pub(crate) command: Vec<String>,
    pub(crate) time_limit: SignedDuration,
    pub(crate) files: Vec<String>,
    pub(crate) revision: Option<String>,
}

impl Manifest {
    pub(crate) fn read(root: &Path, id: &str) -> anyhow::Result<Manifest> {
        ensure!(
            is_case_id(id),
            "{id:?} is not a case id: use lowercase letters, digits and dashes, starting with a letter or digit"
        );
        let path = root.join(CASES_DIR).join(format!("{id}.toml"));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read the case {id} at {}", path.display()))?;
        toml::from_str(&text)
            .with_context(|| format!("{} does not describe a case", path.display()))
    }

    pub(crate) fn refuse_short_revisions(&self) -> anyhow::Result<()> {
        let sealed = self
            .sealed_check
            .as_ref()
            .and_then(|sealed| sealed.revision.as_ref())
            .map(|revision| ("sealed_check.revision", revision));
        for (field, revision) in [("base", &self.base), ("landed", &self.landed)]
            .into_iter()
            .chain(sealed)
        {
            ensure!(
                is_full_revision(revision),
                "its {field} is {revision:?}: write the full commit id, as git rev-parse prints it"
            );
        }
        Ok(())
    }
}

fn is_case_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_full_revision(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::{is_case_id, is_full_revision};

    #[test]
    fn a_case_id_is_one_plain_file_stem() {
        for good in ["login-timeout", "a1", "9"] {
            assert!(is_case_id(good), "{good}");
        }
        for bad in ["", "-a", "../a", "a/b", "A", "a.b"] {
            assert!(!is_case_id(bad), "{bad}");
        }
    }

    #[test]
    fn only_a_full_commit_id_is_a_revision() {
        assert!(is_full_revision(&"a1".repeat(20)));
        assert!(is_full_revision(&"a1".repeat(32)));
        for bad in ["main", "a1b2c3d", &"A1".repeat(20), &"g1".repeat(20)] {
            assert!(!is_full_revision(bad), "{bad}");
        }
    }
}
