use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use strum::IntoEnumIterator;

use crate::files::Filed;
use crate::id::OfAdoptions;
use crate::{AdoptionId, Goal, Id, Pinned, Rewording};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adoption {
    pub(crate) id: AdoptionId,
    pub title: String,
    pub replaces: String,
    pub evidence: Vec<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<Goal>,
    pub reopen_when: String,
    pub scope: Vec<Scope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewords: Vec<Rewording>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_arm: Option<DefaultArm>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultArm {
    pub fingerprint_before: String,
    pub fingerprint_after: String,
}

impl Filed for Adoption {
    type Kind = OfAdoptions;

    fn id(&self) -> AdoptionId {
        self.id
    }
}

impl Adoption {
    pub fn id(&self) -> AdoptionId {
        self.id
    }

    pub fn titled(&self) -> String {
        format!("{} ({})", self.title, self.id)
    }

    pub(crate) fn unstated(&self) -> Vec<&'static str> {
        let blank = |text: &str| text.trim().is_empty();
        let arm = self.default_arm.as_ref();
        [
            ("title", blank(&self.title)),
            ("replaces", blank(&self.replaces)),
            ("evidence", self.evidence.is_empty() && self.issue.is_none()),
            ("reopen_when", blank(&self.reopen_when)),
            (
                "scope",
                self.scope.is_empty() || self.scope.iter().any(|scope| blank(&scope.path)),
            ),
            (
                "scope text",
                self.scope
                    .iter()
                    .any(|scope| scope.text.as_deref().is_some_and(blank)),
            ),
            (
                "rewords fingerprints",
                self.rewords.iter().any(Rewording::is_blank),
            ),
            (
                "default_arm.fingerprint_before",
                arm.is_some_and(|arm| blank(&arm.fingerprint_before)),
            ),
            (
                "default_arm.fingerprint_after",
                arm.is_some_and(|arm| blank(&arm.fingerprint_after)),
            ),
        ]
        .into_iter()
        .filter_map(|(field, unstated)| unstated.then_some(field))
        .collect()
    }

    pub(crate) fn beyond_its_issue(&self) -> impl Iterator<Item = &Scope> {
        let rests_on_an_issue_alone = self.issue.is_some() && self.evidence.is_empty();
        self.scope
            .iter()
            .filter(move |scope| rests_on_an_issue_alone && !scope.is_pinned())
    }
}

impl Scope {
    fn is_pinned(&self) -> bool {
        Pinned::iter().any(|text| text.path() == self.path)
    }

    pub(crate) fn removes(&self, path: &str) -> bool {
        self.text.is_none()
            && !self.path.trim().is_empty()
            && Path::new(path).starts_with(&self.path)
    }

    pub(crate) fn is_from_the_root(&self) -> bool {
        let names: Vec<_> = Path::new(&self.path)
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        names.join("/") == self.path
    }
}

#[cfg(test)]
mod tests {
    use super::Scope;

    #[test]
    fn a_scope_path_has_one_spelling_from_the_repos_root() {
        for (path, is_from_the_root) in [
            ("AGENTS.md", true),
            ("crates/harness/src/main.rs", true),
            ("docs", true),
            ("./AGENTS.md", false),
            ("docs/", false),
            ("docs//harness.md", false),
            ("docs/./harness.md", false),
            ("docs/../AGENTS.md", false),
            ("../AGENTS.md", false),
            ("/made/up.md", false),
        ] {
            let scope = Scope {
                path: String::from(path),
                text: None,
            };
            assert_eq!(scope.is_from_the_root(), is_from_the_root, "{path}");
        }
    }
}
