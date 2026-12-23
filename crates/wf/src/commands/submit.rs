use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;
use tracker::UnitId;

use super::open_store;
use crate::output::{Output, Render};

pub(super) struct Submission<'a> {
    pub(super) unit: UnitId,
    pub(super) attempt: u32,
    pub(super) effect: i64,
    pub(super) outcome: lane::Submitted,
    pub(super) report: &'a str,
}

pub(super) fn submit(
    submission: Submission<'_>,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let Submission {
        unit,
        attempt,
        effect,
        outcome,
        report,
    } = submission;
    let mut store = open_store(state_dir, now)?;
    let waits_on = lane::submit(&mut store, unit, attempt, effect, outcome, report, now)?;
    out.show(&Submitted {
        unit,
        attempt,
        outcome: outcome.stored(),
        waits_on: waits_on.iter().map(SubmittedQuestion::of).collect(),
    })
}

#[derive(Debug, Serialize)]
pub(crate) struct Submitted {
    pub(crate) unit: UnitId,
    pub(crate) attempt: u32,
    pub(crate) outcome: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) waits_on: Vec<SubmittedQuestion>,
}

#[derive(Debug, Serialize)]
pub(crate) struct SubmittedQuestion {
    pub(crate) question: String,
    pub(crate) title: String,
}

impl SubmittedQuestion {
    pub(crate) fn of(question: &tracker::Question) -> SubmittedQuestion {
        SubmittedQuestion {
            question: question.reference().to_string(),
            title: question.title.clone(),
        }
    }
}

impl Render for Submitted {
    fn human(&self) -> String {
        let mut text = format!(
            "recorded {} for unit {} at attempt {}",
            self.outcome, self.unit, self.attempt
        );
        if !self.waits_on.is_empty() {
            let asked: Vec<String> = self
                .waits_on
                .iter()
                .map(|asked| format!("{} {:?}", asked.question, asked.title))
                .collect();
            text.push_str(&format!(", asking the owner {}", asked.join(", ")));
        }
        text.push_str(": the session is over, so stop now");
        text
    }
}
