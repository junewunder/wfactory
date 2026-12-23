use std::path::Path;

use experiments::{Outcome, Problems, Record, Records, State};
use serde::Serialize;
use tracker::Cursor;
use wf::Timestamp;

use crate::free_text::FreeText;
use crate::names::{Name, Names};

const WITHOUT_A_GOAL: &str = "Experiments that name no goal in the list";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Experiments {
    pub how_we_know: Vec<Tried>,
    pub what_remains_uncertain: Vec<StillAsked>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tried {
    pub experiment: Name,
    pub outcome: Outcome,
    pub learned: FreeText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StillAsked {
    pub experiment: Name,
    pub state: String,
    pub question: FreeText,
}

pub struct OnRecord {
    pub records: Vec<Record>,
    files: Records,
}

impl OnRecord {
    pub fn in_checkout(root: &Path) -> Result<OnRecord, Problems> {
        let files = Records::of_checkout(root);
        Ok(OnRecord {
            records: files.all()?,
            files,
        })
    }

    pub(crate) fn changed_after(&self, record: &Record, since: Cursor) -> bool {
        std::fs::metadata(self.files.path(record.id()))
            .and_then(|file| file.modified())
            .ok()
            .and_then(|written| Timestamp::try_from(written).ok())
            .is_none_or(|written| written.as_millisecond() > since.at)
    }
}

impl Experiments {
    pub(crate) fn of<'r>(
        records: impl IntoIterator<Item = &'r Record>,
        names: &Names<'_>,
    ) -> Experiments {
        let mut experiments = Experiments::default();
        for record in records {
            let experiment = names.name(Some(&record.name), record.id().to_string());
            match (record.status(), record.outcome, record.learned.first()) {
                (State::Closed, Some(outcome), Some(learned)) => {
                    experiments.how_we_know.push(Tried {
                        experiment,
                        outcome,
                        learned: names.prose(learned),
                    });
                }
                (state, _, _) => experiments.what_remains_uncertain.push(StillAsked {
                    experiment,
                    state: state.to_string(),
                    question: names.prose(&record.question),
                }),
            }
        }
        experiments
    }

    pub(crate) fn lines_without_a_goal(&self) -> Vec<String> {
        let entries: Vec<String> = self
            .how_we_know
            .iter()
            .map(Tried::words)
            .chain(self.what_remains_uncertain.iter().map(StillAsked::words))
            .collect();
        if entries.is_empty() {
            return entries;
        }
        std::iter::once(WITHOUT_A_GOAL.to_owned())
            .chain(entries)
            .collect()
    }
}

impl Tried {
    pub(crate) fn by_name(&self) -> String {
        format!("experiment {}: {}", self.outcome, self.experiment)
    }

    pub(crate) fn words(&self) -> String {
        format!(
            "- {}: experiment {}. {}",
            self.experiment, self.outcome, self.learned
        )
    }
}

impl StillAsked {
    pub(crate) fn by_name(&self) -> String {
        format!("experiment {}: {}", self.state, self.experiment)
    }

    pub(crate) fn said(&self) -> String {
        format!("experiment {}. {}", self.state, self.question)
    }

    pub(crate) fn words(&self) -> String {
        format!("- {}: {}", self.experiment, self.said())
    }
}
