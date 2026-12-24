mod reuse;

use std::path::PathBuf;

use jiff::SignedDuration;
use jobs::JobId;

use crate::check::Judged;

pub use reuse::{GATE_TAKES_THIS_PASS, Reuse};

type Note = fn(&FinishedCheck) -> Option<String>;

const NOTES: &[Note] = &[reuse::note];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedCheck {
    pub check: String,
    pub job: JobId,
    pub judged: Judged,
    pub ran: SignedDuration,
    pub output: PathBuf,
    pub output_tail: String,
    pub reuse: Option<Reuse>,
}

impl FinishedCheck {
    pub fn in_words(&self) -> String {
        let verdict = match &self.judged {
            Judged::Pass => String::from("passed"),
            Judged::Fail { why, .. } => format!("failed: {why}"),
            Judged::NoVerdict { why } => format!("gave no verdict: {why}"),
        };
        let notes: String = NOTES
            .iter()
            .filter_map(|note| note(self))
            .map(|note| format!(" {note}"))
            .collect();
        format!(
            "the check {} {verdict}. It ran {:#}.{notes} Full output for job {} is in {}.\n{}",
            self.check,
            SignedDuration::from_secs(self.ran.as_secs()),
            self.job,
            self.output.display(),
            self.output_tail
        )
    }
}
