use crate::records::Error;
use crate::{Outcome, Record};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    pub outcome: String,
    pub learned: Vec<String>,
    pub uncertain: String,
    pub next: String,
}

impl Closing {
    pub(crate) fn fill(&self, record: &mut Record) -> Result<(), Error> {
        let blank = |text: &String| text.trim().is_empty();
        let flags: Vec<&'static str> = [
            ("--outcome", blank(&self.outcome)),
            (
                "--learned",
                self.learned.is_empty() || self.learned.iter().any(blank),
            ),
            ("--uncertain", blank(&self.uncertain)),
            ("--next", blank(&self.next)),
        ]
        .into_iter()
        .filter_map(|(flag, unsaid)| unsaid.then_some(flag))
        .collect();
        if !flags.is_empty() {
            return Err(Error::Unsaid {
                id: record.id,
                flags,
            });
        }
        let outcome: Outcome = self
            .outcome
            .trim()
            .parse()
            .map_err(|_| Error::BadOutcome(self.outcome.clone()))?;
        let learned: Vec<String> = self
            .learned
            .iter()
            .map(|finding| finding.trim().to_owned())
            .collect();
        if let Some(finding) = learned.iter().find(|text| text.contains(['\n', '\r'])) {
            return Err(Error::FindingSpansLines(finding.clone()));
        }
        record.outcome = Some(outcome);
        record.learned = learned;
        record.uncertain = Some(self.uncertain.trim().to_owned());
        record.next = Some(self.next.trim().to_owned());
        Ok(())
    }
}
