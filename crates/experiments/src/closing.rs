use machines::experiment::Event;
use serde::{Deserialize, Serialize};

use crate::decisions::settles;
use crate::records::Error;
use crate::{ArmCounts, Id, Outcome, Record};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    pub outcome: String,
    pub learned: Vec<String>,
    pub uncertain: String,
    pub next: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EarlierClosing {
    pub outcome: Outcome,
    pub learned: Vec<String>,
    pub uncertain: String,
    pub next: String,
    pub reopening_evidence: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trial_counts: Vec<ArmCounts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_used: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::UsageCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub too_easy: Option<crate::TooEasy>,
}

impl EarlierClosing {
    fn of(closed: &Record, evidence: &str) -> Option<EarlierClosing> {
        Some(EarlierClosing {
            outcome: closed.outcome?,
            trial_counts: closed.trial_counts.clone(),
            sessions_used: closed.sessions_used,
            usage: closed.usage,
            too_easy: closed.too_easy,
            learned: closed.learned.clone(),
            uncertain: closed.uncertain.clone()?,
            next: closed.next.clone()?,
            reopening_evidence: evidence.trim().to_owned(),
        })
    }
}

pub(crate) fn set_aside(record: &mut Record, evidence: &str) {
    let earlier = EarlierClosing::of(record, evidence);
    record.earlier_closings.extend(earlier);
    record.outcome = None;
    record.learned.clear();
    record.uncertain = None;
    record.next = None;
    record.trial_counts.clear();
    record.sessions_used = None;
    record.usage = None;
    record.too_easy = None;
}

pub(crate) fn refuse_forgetting(kept: &Record, record: &Record, event: Event) -> Result<(), Error> {
    let mut expected = kept.earlier_closings.clone();
    if event == Event::Reopen {
        let evidence = record
            .earlier_closings
            .get(expected.len())
            .map_or("", |earlier| &earlier.reopening_evidence);
        expected.extend(EarlierClosing::of(kept, evidence));
    }
    if record.earlier_closings != expected {
        return Err(Error::Forgotten { id: kept.id, event });
    }
    Ok(())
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
    )?;
    match (record.outcome, record.too_easy) {
        (Some(outcome), Some(why)) if settles(outcome) => Err(Error::TooEasy {
            title: record.title(),
            outcome,
            why,
        }),
        _ => Ok(()),
    }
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
