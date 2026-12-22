use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, ensure};
use jiff::SignedDuration;
use serde::Deserialize;

use crate::asked::RecordedAnswer;
use crate::materialize::CASES_DIR;
use crate::named_results::NamedResults;
use crate::split::{Split, Use};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) title: String,
    pub(crate) unit: String,
    pub(crate) goal: String,
    pub(crate) attempt: u32,
    pub(crate) base: String,
    pub(crate) landed: String,
    pub(crate) split: Split,
    pub(crate) sealed_check: Option<SealedCheck>,
    pub(crate) recorded_answer: Option<RecordedAnswer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealedCheck {
    pub(crate) command: Vec<String>,
    pub(crate) time_limit: SignedDuration,
    pub(crate) files: Vec<String>,
    pub(crate) revision: Option<String>,
    pub(crate) results: Option<NamedResults>,
}

impl Manifest {
    pub(crate) fn open(root: &Path, id: &str, purpose: Use) -> anyhow::Result<Manifest> {
        let manifest = Manifest::read(root, id)?;
        ensure!(
            purpose.may_open(manifest.split),
            "{} ({id}) is held out, so development use may not open it: choose a development case, or pass --use evaluation if this run judges finished work",
            manifest.title
        );
        tracing::info!(
            name: "case.opened",
            case = id,
            title = manifest.title,
            goal = manifest.goal,
            split = manifest.split.name(),
            "use" = purpose.name(),
            "case.opened"
        );
        Ok(manifest)
    }

    pub(crate) fn read_all(root: &Path) -> anyhow::Result<BTreeMap<String, Manifest>> {
        let dir = root.join(CASES_DIR);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot list {}", dir.display()));
            }
        };
        let mut manifests = BTreeMap::new();
        for entry in entries {
            let name = entry
                .with_context(|| format!("cannot list {}", dir.display()))?
                .file_name();
            if let Some(id) = name.to_string_lossy().strip_suffix(".toml") {
                manifests.insert(id.to_owned(), Manifest::read(root, id)?);
            }
        }
        Ok(manifests)
    }

    fn read(root: &Path, id: &str) -> anyhow::Result<Manifest> {
        ensure!(
            is_case_id(id),
            "{id:?} is not a case id: use lowercase letters, digits and dashes, starting with a letter or digit"
        );
        let path = root.join(CASES_DIR).join(format!("{id}.toml"));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read the case {id} at {}", path.display()))?;
        let manifest: Manifest = toml::from_str(&text)
            .with_context(|| format!("{} does not describe a case", path.display()))?;
        ensure!(
            !manifest.goal.is_empty() && !manifest.goal.contains(char::is_whitespace),
            "{} ({id}) has the goal {:?}: write the key of its issue's parent, or its unit's own key when the issue has no parent",
            manifest.title,
            manifest.goal
        );
        if let Some(answer) = &manifest.recorded_answer {
            answer
                .refuse_blank()
                .with_context(|| format!("cannot use {} ({id})", manifest.title))?;
        }
        Ok(manifest)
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
