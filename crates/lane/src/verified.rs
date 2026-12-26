mod at_a_stop;
mod by_eye;
mod checks;
mod in_words;
mod loosened;
mod runs;
mod uncovered;

use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use os::Os;
use proof::TestsHeld;
use serde::Serialize;
use store::Store;

use crate::files_here::{files_as_they_stand, git_tree_of};
use crate::needed_checks::{FilesOfRun, NeededChecks};
use crate::owner::OwnerScope;
use crate::owner_check::{HoldsBy, OwnerChecks};
use crate::{Error, Repo};

pub const VERIFIED_PARTS: &[VerifiedPart] = &[
    checks::lines,
    by_eye::lines,
    uncovered::lines,
    loosened::lines,
];
pub const PARTS_AT_A_STOP: &[VerifiedPart] = &[checks::lines, by_eye::lines, uncovered::lines];

pub type VerifiedPart = fn(&mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error>;

pub struct AskedAbout<'a> {
    pub store: &'a mut Store,
    pub checkout: &'a Path,
    pub tree: &'a str,
    pub needed: &'a NeededChecks,
    pub(crate) files: &'a str,
    pub(crate) scope: &'a OwnerScope,
    pub(crate) os: &'a dyn Os,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifiedLine {
    Checked(CheckedLine),
    Failed(FailedLine),
    NotChecked(NotCheckedLine),
    Loosened(LoosenedLine),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptRun {
    pub job: JobId,
    pub output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedLine {
    pub what: String,
    pub at: Timestamp,
    pub took: Option<SignedDuration>,
    pub run: Option<KeptRun>,
    pub holds_by: Option<HoldsBy>,
    pub seen: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedLine {
    pub what: String,
    pub at: Timestamp,
    pub took: Option<SignedDuration>,
    pub why: String,
    pub failures: Vec<String>,
    pub run: Option<KeptRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotCheckedLine {
    pub what: String,
    #[serde(flatten)]
    pub reason: NotCheckedSince,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum RanTo {
    Passed,
    Failed { why: String },
    NoVerdict { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettledNothing {
    pub why: String,
    pub at: Timestamp,
    pub run: Option<KeptRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum NotCheckedSince {
    NeverRan,
    RanOnEarlierFiles {
        ran: RanTo,
        at: Timestamp,
        files_changed_since: Option<usize>,
        run: Option<KeptRun>,
    },
    RanOnFilesFromElsewhere {
        ran: RanTo,
        at: Timestamp,
        files_that_differ: Option<usize>,
        run: Option<KeptRun>,
    },
    RanOnUnknownFiles {
        ran: RanTo,
        at: Timestamp,
        run: Option<KeptRun>,
    },
    PassedWhileFilesChanged {
        at: Timestamp,
        run: Option<KeptRun>,
    },
    NoVerdict {
        why: String,
        at: Timestamp,
        run: Option<KeptRun>,
    },
    PassSetAside {
        at: Timestamp,
        run: Option<KeptRun>,
        later: Option<SettledNothing>,
    },
    NotHeardYet {
        job: JobId,
        started_on: FilesOfRun,
    },
    WaitsForAPerson {
        do_this: String,
        should_see: String,
    },
    NoCheckCovers {
        files: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoosenedLine {
    pub file: String,
    #[serde(flatten)]
    pub by: LoosenedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum LoosenedBy {
    TestFileRemoved { held: Option<TestsHeld> },
    TestRemoved { test: String },
    TestSkipped(QuotedLine),
    OtherTestsSkipped(QuotedLine),
    LintAllowed(QuotedLine),
    DecidesTheChecks,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuotedLine {
    pub line: usize,
    pub text: String,
    #[serde(skip)]
    pub seen_at: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verified {
    pub headline: String,
    pub since: String,
    pub tree: String,
    pub changed: usize,
    pub checked: Vec<CheckedLine>,
    pub failed: Vec<FailedLine>,
    pub not_checked: Vec<NotCheckedLine>,
    pub loosened: Vec<LoosenedLine>,
}

impl OwnerScope {
    pub fn files_as_they_stand(&self) -> Result<String, Error> {
        let files = files_as_they_stand(&self.checkout, &format!("{}-stands", self.server))?;
        Ok(git_tree_of(&files).to_owned())
    }

    pub fn verified(
        &self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        repo: &Repo,
        known: &OwnerChecks,
        parts: &[VerifiedPart],
    ) -> Result<Verified, Error> {
        let (needed, files) = self.needed_on_files(store, os, now, repo, known)?;
        let mut lines = Vec::new();
        if needed.changed > 0 {
            let mut about = AskedAbout {
                store,
                checkout: &self.checkout,
                tree: git_tree_of(&files),
                files: &files,
                needed: &needed,
                scope: self,
                os,
            };
            for part in parts {
                lines.extend(part(&mut about)?);
            }
        }
        Ok(Verified::of(needed, git_tree_of(&files).to_owned(), lines))
    }
}

impl Verified {
    fn of(needed: NeededChecks, tree: String, lines: Vec<VerifiedLine>) -> Verified {
        let mut verified = Verified {
            headline: String::new(),
            since: needed.since,
            tree,
            changed: needed.changed,
            checked: Vec::new(),
            failed: Vec::new(),
            not_checked: Vec::new(),
            loosened: Vec::new(),
        };
        for line in lines {
            match line {
                VerifiedLine::Checked(line) => verified.checked.push(line),
                VerifiedLine::Failed(line) => verified.failed.push(line),
                VerifiedLine::NotChecked(line) => verified.not_checked.push(line),
                VerifiedLine::Loosened(line) => verified.loosened.push(line),
            }
        }
        verified.headline = verified.in_one_line();
        verified
    }
}
