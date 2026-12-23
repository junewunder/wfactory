use serde::{Deserialize, Serialize};

use crate::files::Filed;
use crate::id::OfRetirements;
use crate::{AdoptionId, Id, RetirementId, Rewording, Scope};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retirement {
    pub(crate) id: RetirementId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    pub return_when: String,
    pub retires: Retires,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewords: Vec<Rewording>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Keys", into = "Keys")]
pub enum Retires {
    Scope(Scope),
    Adoption(AdoptionId),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adoption: Option<AdoptionId>,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "retires names one thing: give it a path, a path and a text in that file, or an adoption alone"
)]
struct NotOneThing;

impl TryFrom<Keys> for Retires {
    type Error = NotOneThing;

    fn try_from(keys: Keys) -> Result<Retires, NotOneThing> {
        match keys {
            Keys {
                path: Some(path),
                text,
                adoption: None,
            } => Ok(Retires::Scope(Scope { path, text })),
            Keys {
                path: None,
                text: None,
                adoption: Some(id),
            } => Ok(Retires::Adoption(id)),
            _ => Err(NotOneThing),
        }
    }
}

impl From<Retires> for Keys {
    fn from(retires: Retires) -> Keys {
        match retires {
            Retires::Scope(Scope { path, text }) => Keys {
                path: Some(path),
                text,
                adoption: None,
            },
            Retires::Adoption(id) => Keys {
                path: None,
                text: None,
                adoption: Some(id),
            },
        }
    }
}

impl Filed for Retirement {
    type Kind = OfRetirements;

    fn id(&self) -> RetirementId {
        self.id
    }
}

impl Retirement {
    pub fn id(&self) -> RetirementId {
        self.id
    }

    pub fn titled(&self) -> String {
        format!("{} ({})", self.title, self.id)
    }

    pub(crate) fn adoption(&self) -> Option<AdoptionId> {
        match self.retires {
            Retires::Adoption(id) => Some(id),
            Retires::Scope(_) => None,
        }
    }

    pub(crate) fn unstated(&self) -> Vec<&'static str> {
        let blank = |text: &str| text.trim().is_empty();
        let scope = match &self.retires {
            Retires::Scope(scope) => Some(scope),
            Retires::Adoption(_) => None,
        };
        [
            ("title", blank(&self.title)),
            (
                "evidence or observed",
                self.evidence.is_empty() && self.observed.is_none(),
            ),
            ("observed", self.observed.as_deref().is_some_and(blank)),
            ("return_when", blank(&self.return_when)),
            (
                "retires.path",
                scope.is_some_and(|scope| blank(&scope.path)),
            ),
            (
                "retires.text",
                scope.is_some_and(|scope| scope.text.as_deref().is_some_and(blank)),
            ),
            (
                "rewords fingerprints",
                self.rewords.iter().any(Rewording::is_blank),
            ),
        ]
        .into_iter()
        .filter_map(|(field, unstated)| unstated.then_some(field))
        .collect()
    }
}
