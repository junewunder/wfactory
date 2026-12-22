use crate::records::Error;
use crate::{Id, Outcome, Record};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    pub outcome: String,
    pub learned: Vec<String>,
    pub uncertain: String,
    pub next: String,
}

impl Closing {
    pub(crate) fn fill(&self, record: &mut Record) -> Result<(), Error> {
        refuse_unsaid(
            record.id,
            Some(&self.outcome),
            &self.learned,
            Some(&self.uncertain),
            Some(&self.next),
        )?;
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

pub(crate) fn refuse_unclosing(record: &Record) -> Result<(), Error> {
    let outcome = record.outcome.map(|outcome| outcome.to_string());
    refuse_unsaid(
        record.id,
        outcome.as_deref(),
        &record.learned,
        record.uncertain.as_deref(),
        record.next.as_deref(),
    )
}

fn refuse_unsaid(
    id: Id,
    outcome: Option<&str>,
    learned: &[String],
    uncertain: Option<&str>,
    next: Option<&str>,
) -> Result<(), Error> {
    let blank = |text: &str| text.trim().is_empty();
    let flags: Vec<&'static str> = [
        ("--outcome", outcome.is_none_or(blank)),
        (
            "--learned",
            learned.is_empty() || learned.iter().any(|finding| blank(finding)),
        ),
        ("--uncertain", uncertain.is_none_or(blank)),
        ("--next", next.is_none_or(blank)),
    ]
    .into_iter()
    .filter_map(|(flag, unsaid)| unsaid.then_some(flag))
    .collect();
    if flags.is_empty() {
        return Ok(());
    }
    Err(Error::Unsaid { id, flags })
}
