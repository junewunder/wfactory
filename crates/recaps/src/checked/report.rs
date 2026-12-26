use std::collections::BTreeMap;

use facts::{Ended, StartedBy};
use jiff::Timestamp;
use serde::Serialize;
use wf::report::nearest_rank;

use super::order::{AfterTheLastEdit, Order};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WhyUnknown {
    OnlyInTheLog,
    TranscriptDeleted,
    InAFolderNotGiven,
    HistoryOfCodex,
    LinesNotRead,
    NotUnderstood,
    MayHaveEdited,
    NoEditSettled,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub session: String,
    pub started_by: Option<StartedBy>,
    pub last_event: Option<Timestamp>,
    pub ended: Option<Ended>,
    pub order: Result<Order, WhyUnknown>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Spread {
    pub sessions: usize,
    pub least: u64,
    pub median: u64,
    pub p90: u64,
    pub most: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counted {
    pub sessions: usize,
    pub passed: usize,
    pub failed: usize,
    pub result_unknown: usize,
    pub still_running: usize,
    pub unchecked: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Told {
    pub session: String,
    pub started_by: Option<StartedBy>,
    pub last_event: Option<Timestamp>,
    pub ended: Option<Ended>,
    #[serde(flatten)]
    pub order: Order,
}

#[derive(Debug, Clone, Serialize)]
pub struct Unknown {
    pub session: String,
    pub started_by: Option<StartedBy>,
    pub last_event: Option<Timestamp>,
    pub why: WhyUnknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub stopped: Vec<Told>,
    pub not_stopped: Vec<Told>,
    pub unknown: Vec<Unknown>,
    pub after_the_last_edit: Counted,
    pub without_a_check: usize,
    pub edits_before_the_first_check: Option<Spread>,
    pub edits_before_the_first_failure: Option<Spread>,
    pub by_part: BTreeMap<String, Counted>,
}

impl WhyUnknown {
    pub fn in_words(self) -> &'static str {
        match self {
            WhyUnknown::OnlyInTheLog => {
                "its transcript is gone, and the log does not say in which order it edited and checked"
            }
            WhyUnknown::TranscriptDeleted => {
                "its transcript was deleted, and the facts kept of it do not say in which order it edited and checked"
            }
            WhyUnknown::InAFolderNotGiven => {
                "its transcript is in a folder that an earlier command was given: give that folder again with --transcripts"
            }
            WhyUnknown::HistoryOfCodex => {
                "it is a session of Codex, and only transcripts of Claude Code are read for the order of edits and checks"
            }
            WhyUnknown::LinesNotRead => "lines of its transcript could not be read",
            WhyUnknown::NotUnderstood => {
                "wf does not understand all that its app wrote, so its edits, its checks or its end are unknown: facts formats says what"
            }
            WhyUnknown::MayHaveEdited => {
                "after its last check, or without one, it may have written a file that its transcript does not settle"
            }
            WhyUnknown::NoEditSettled => {
                "a check began after all it may have edited, but its transcript does not settle that any edit was made"
            }
        }
    }
}

impl Spread {
    fn of(counts: impl Iterator<Item = usize>) -> Option<Spread> {
        let mut sorted: Vec<f64> = counts.map(|count| count as f64).collect();
        sorted.sort_by(f64::total_cmp);
        let at = |fraction| nearest_rank(&sorted, fraction) as u64;
        (!sorted.is_empty()).then(|| Spread {
            sessions: sorted.len(),
            least: at(0.0),
            median: at(0.5),
            p90: at(0.9),
            most: at(1.0),
        })
    }
}

impl Counted {
    fn add(&mut self, after: AfterTheLastEdit) {
        self.sessions += 1;
        *match after {
            AfterTheLastEdit::Passed => &mut self.passed,
            AfterTheLastEdit::Failed => &mut self.failed,
            AfterTheLastEdit::ResultUnknown => &mut self.result_unknown,
            AfterTheLastEdit::StillRunning => &mut self.still_running,
            AfterTheLastEdit::Unchecked => &mut self.unchecked,
        } += 1;
    }
}

impl Report {
    pub fn of(sessions: Vec<Session>) -> Report {
        let mut told = Vec::new();
        let mut unknown = Vec::new();
        for Session {
            session,
            started_by,
            last_event,
            ended,
            order,
        } in sessions
        {
            match order {
                Ok(order) => told.push(Told {
                    session,
                    started_by,
                    last_event,
                    ended,
                    order,
                }),
                Err(why) => unknown.push(Unknown {
                    session,
                    started_by,
                    last_event,
                    why,
                }),
            }
        }
        let (not_stopped, stopped): (Vec<Told>, Vec<Told>) = told
            .into_iter()
            .partition(|told| told.ended == Some(Ended::StillOpen));
        let mut after_the_last_edit = Counted::default();
        let mut by_part: BTreeMap<String, Counted> = BTreeMap::new();
        for told in &stopped {
            after_the_last_edit.add(told.order.after_the_last_edit);
            for (part, after) in &told.order.by_part {
                by_part.entry(part.clone()).or_default().add(*after);
            }
        }
        let orders = || stopped.iter().map(|told| &told.order);
        Report {
            after_the_last_edit,
            without_a_check: orders().filter(|order| order.checks == 0).count(),
            edits_before_the_first_check: Spread::of(
                orders().filter_map(|order| order.edits_before_the_first_check),
            ),
            edits_before_the_first_failure: Spread::of(
                orders().filter_map(|order| Some(order.first_failure?.edits_before)),
            ),
            by_part,
            stopped,
            not_stopped,
            unknown,
        }
    }
}
