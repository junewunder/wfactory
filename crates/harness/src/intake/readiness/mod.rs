mod defects;
mod general;
mod house;
mod markdown;
mod phrases;
mod places;
mod prerequisites;
mod references;
pub(super) mod reserved;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;

use super::Assignment;

pub use defects::of_defects;
pub use general::GENERAL;
pub use house::HOUSE;
pub use markdown::on_one_line;

#[derive(Debug, Clone, Copy)]
pub struct Question {
    pub key: &'static str,
    pub asks: &'static str,
    pub ready: Answer,
    pub asked_of: AskedOf,
    pub read: fn(&Assignment) -> Reading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedOf {
    EveryIssue,
    IssuesLabelled(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub url: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub answer: Answer,
    pub evidence: Vec<Quote>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    pub key: &'static str,
    pub asks: &'static str,
    pub ready: Answer,
    pub reading: Reading,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub answered: Vec<Answered>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    FallsShort,
    Unsettled,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAskedTwice(pub &'static str);

pub fn review(record: &Assignment, sets: &[&[Question]]) -> Result<Review, KeyAskedTwice> {
    let questions = || sets.iter().copied().flatten();
    let mut keys = BTreeSet::new();
    if let Some(twice) = questions().find(|question| !keys.insert(question.key)) {
        return Err(KeyAskedTwice(twice.key));
    }
    let answered = questions()
        .filter(|question| question.asked_of.includes(record))
        .map(|question| Answered {
            key: question.key,
            asks: question.asks,
            ready: question.ready,
            reading: (question.read)(record),
        })
        .collect();
    Ok(Review { answered })
}

pub fn log(record: &Assignment, sets: &[&[Question]]) {
    match review(record, sets) {
        Ok(review) => tracing::info!(
            name: "readiness.reviewed",
            issue = %record.url,
            yes = review.count(Answer::Yes),
            no = review.count(Answer::No),
            unknown = review.count(Answer::Unknown),
            %review
        ),
        Err(error) => {
            tracing::warn!(name: "readiness.refused", issue = %record.url, %error);
        }
    }
}

impl AskedOf {
    fn includes(self, record: &Assignment) -> bool {
        match self {
            AskedOf::EveryIssue => true,
            AskedOf::IssuesLabelled(wanted) => record
                .labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case(wanted)),
        }
    }
}

impl Answered {
    fn standing(&self) -> Standing {
        match self.reading.answer {
            Answer::Unknown => Standing::Unsettled,
            answer if answer == self.ready => Standing::Ready,
            _ => Standing::FallsShort,
        }
    }
}

impl Review {
    pub fn standing(&self) -> Standing {
        self.answered
            .iter()
            .map(Answered::standing)
            .min()
            .unwrap_or(Standing::Ready)
    }

    pub fn count(&self, answer: Answer) -> usize {
        self.with(answer).count()
    }

    fn with(&self, answer: Answer) -> impl Iterator<Item = &Answered> {
        self.answered
            .iter()
            .filter(move |answered| answered.reading.answer == answer)
    }
}

impl Answer {
    pub fn word(self) -> &'static str {
        match self {
            Answer::Yes => "yes",
            Answer::No => "no",
            Answer::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Review {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (answer, heading) in [
            (Answer::Yes, "yes"),
            (Answer::No, "no"),
            (Answer::Unknown, "unknown, counted as neither yes nor no"),
        ] {
            writeln!(out, "{heading}: {}", self.count(answer))?;
            for answered in self.with(answer) {
                writeln!(out, "  {}: {}", answered.key, answered.asks)?;
                for quote in &answered.reading.evidence {
                    writeln!(out, "    {:?} in {}", quote.text, quote.url)?;
                }
            }
        }
        Ok(())
    }
}

impl fmt::Display for KeyAskedTwice {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "two readiness questions have the key `{}`: rename one, so an answer names one question",
            self.0
        )
    }
}
