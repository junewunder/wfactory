use std::collections::BTreeMap;
use std::fmt;

use machines::experiment::State;

use crate::{Id, Record, replacement};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Due {
    NotClosed { evidence: Record },
    Replaced { evidence: Record, by: Record },
    Contradicted { evidence: Record, by: Record },
}

impl Due {
    pub(crate) fn from_evidence(evidence: &Record, records: &BTreeMap<Id, Record>) -> Vec<Due> {
        let not_closed = (evidence.status() != State::Closed).then(|| Due::NotClosed {
            evidence: evidence.clone(),
        });
        let replaced = replacement(records.values(), evidence.id()).map(|by| Due::Replaced {
            evidence: evidence.clone(),
            by: by.clone(),
        });
        let contradicted = records
            .values()
            .filter(|record| record.has_contradicted() == Some(evidence.id()))
            .map(|by| Due::Contradicted {
                evidence: evidence.clone(),
                by: by.clone(),
            });
        not_closed
            .into_iter()
            .chain(replaced)
            .chain(contradicted)
            .collect()
    }

    pub fn evidence(&self) -> &Record {
        match self {
            Due::NotClosed { evidence }
            | Due::Replaced { evidence, .. }
            | Due::Contradicted { evidence, .. } => evidence,
        }
    }

    pub fn by(&self) -> Option<&Record> {
        match self {
            Due::NotClosed { .. } => None,
            Due::Replaced { by, .. } | Due::Contradicted { by, .. } => Some(by),
        }
    }
}

impl fmt::Display for Due {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Due::NotClosed { evidence } => write!(
                f,
                "{} is no longer closed: it is {}",
                evidence.title(),
                evidence.standing()
            ),
            Due::Replaced { evidence, by } => {
                write!(f, "{} is replaced by {}", evidence.title(), by.title())
            }
            Due::Contradicted { evidence, by } => write!(
                f,
                "{} is contradicted by {}, which is {}",
                evidence.title(),
                by.title(),
                by.standing()
            ),
        }
    }
}
