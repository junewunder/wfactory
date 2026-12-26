mod reuse;

use std::path::PathBuf;

use jiff::SignedDuration;
use jobs::JobId;

use crate::check::Judged;
use crate::check_answer::check_and_target;
use crate::check_fix::{self, CheckFix};
use crate::check_wait::SharedRun;
use crate::owner_check::{ChangedFiles, target};
use crate::tests_ran::{self, TestsRan};
use crate::unsteady::UnsteadyTest;
use crate::what_failed::{
    ReadForASession, failures_then_tail, last_lines_of_a_pass, shown_though_it_passed,
};

pub use reuse::{GATE_TAKES_THIS_PASS, Reuse};

type Note = fn(&FinishedCheck) -> Option<String>;

const NOTES: &[Note] = &[
    target::note,
    whose_run,
    failures_in_a_pass,
    tests_ran::note,
    reuse::note,
    not_covered,
    check_fix::note,
];

fn whose_run(finished: &FinishedCheck) -> Option<String> {
    finished.shared.as_deref().map(SharedRun::note)
}

fn not_covered(finished: &FinishedCheck) -> Option<String> {
    finished.changed_since.as_ref().map(ChangedFiles::note)
}

fn failures_in_a_pass(finished: &FinishedCheck) -> Option<String> {
    (finished.judged == Judged::Pass)
        .then(|| shown_though_it_passed(finished.what_failed.as_deref()))
        .flatten()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedCheck {
    pub check: String,
    pub target: Option<String>,
    pub job: JobId,
    pub judged: Judged,
    pub ran: SignedDuration,
    pub output: PathBuf,
    pub what_failed: Option<Box<ReadForASession>>,
    pub unsteady: Vec<UnsteadyTest>,
    pub output_tail: String,
    pub tests_ran: TestsRan,
    pub reuse: Option<Reuse>,
    pub changed_since: Option<ChangedFiles>,
    pub fix: Option<Box<CheckFix>>,
    pub shared: Option<Box<SharedRun>>,
}

impl FinishedCheck {
    pub fn in_words(&self) -> String {
        format!("{}\n{}", self.verdict_in_words(), self.output_in_words())
    }

    pub(crate) fn output_in_words(&self) -> String {
        if self.judged == Judged::Pass {
            return format!(
                "The output ends:\n{}",
                last_lines_of_a_pass(&self.output_tail)
            );
        }
        failures_then_tail(
            self.what_failed.as_deref(),
            &self.unsteady,
            &self.output_tail,
        )
    }

    pub fn verdict_in_words(&self) -> String {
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
            "the check {} {verdict}. It ran {:#}.{notes} Full output for job {} is in {}.",
            check_and_target(&self.check, self.target.as_deref()),
            SignedDuration::from_secs(self.ran.as_secs()),
            self.job,
            self.output.display()
        )
    }
}
