use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use facts::{NamedChecks, Outcome};
use jiff::Timestamp;
use serde::Serialize;
use wf::report::shell::{FilesWritten, files_written_around};

use super::report::WhyUnknown;
use crate::evidence::{CheckRun, Evidence, Used, Verdict};
use crate::work::without_dots;

const WORKTREES_OF_CLAUDE_CODE: &str = ".claude/worktrees";
const OF_GIT: &str = ".git";
const THE_TOP_FOLDER: &str = "the top folder";
const FOLDERS_OF_A_PLACE: usize = 2;
const A_JOB: &str = "job ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterTheLastEdit {
    Passed,
    ResultUnknown,
    StillRunning,
    Failed,
    Unchecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FirstFailure {
    pub began_at: Timestamp,
    pub edits_before: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Order {
    pub edits: usize,
    pub checks: usize,
    pub edits_before_the_first_check: Option<usize>,
    pub first_failure: Option<FirstFailure>,
    pub after_the_last_edit: AfterTheLastEdit,
    pub by_part: BTreeMap<String, AfterTheLastEdit>,
}

pub struct Checkouts(BTreeSet<PathBuf>);

struct Edit {
    at: Timestamp,
    after_the_check_of_its_command: bool,
    parts: BTreeSet<String>,
}

struct Check {
    at: Timestamp,
    verdict: Verdict,
}

impl Checkouts {
    pub fn new(work_trees: impl Iterator<Item = PathBuf>) -> Checkouts {
        let as_named_and_as_found = work_trees.flat_map(|tree| {
            let found = tree.canonicalize().ok();
            [Some(tree), found].into_iter().flatten()
        });
        Checkouts(as_named_and_as_found.collect())
    }

    fn holds(&self, path: &Path) -> bool {
        path.ancestors().any(|folder| self.0.contains(folder))
    }

    fn with_the_one_it_started_in(&self, folder: Option<&PathBuf>) -> Checkouts {
        let gone = folder.filter(|folder| !self.holds(folder)).cloned();
        Checkouts(self.0.iter().cloned().chain(gone).collect())
    }

    fn inside<'f>(&self, file: &'f Path) -> Option<&'f Path> {
        let top = file.ancestors().skip(1).find(|folder| {
            let is_a_work_tree_since_removed = || {
                lane::state_dir_of(folder).is_some()
                    || folder
                        .parent()
                        .is_some_and(|parent| parent.ends_with(WORKTREES_OF_CLAUDE_CODE))
            };
            self.0.contains(*folder) || (self.holds(folder) && is_a_work_tree_since_removed())
        })?;
        let inside = file.strip_prefix(top).ok()?;
        (!inside.starts_with(OF_GIT)).then_some(inside)
    }

    fn parts_of<'f>(&self, files: impl IntoIterator<Item = &'f PathBuf>) -> BTreeSet<String> {
        files
            .into_iter()
            .filter_map(|file| self.inside(&without_dots(file)).map(part_of))
            .collect()
    }
}

fn part_of(file: &Path) -> String {
    let kind = file.extension().map_or_else(
        || String::from("* without an extension"),
        |kind| format!("*.{}", kind.to_string_lossy()),
    );
    let mut parts = file.components();
    match (parts.next(), parts.next()) {
        (Some(top), Some(_)) => format!("{}/**/{kind}", top.as_os_str().to_string_lossy()),
        _ => kind,
    }
}

fn place_of(file: &Path) -> String {
    let folders: Vec<_> = file
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .take(FOLDERS_OF_A_PLACE)
        .map(|folder| folder.as_os_str().to_string_lossy())
        .collect();
    match folders.as_slice() {
        [] => THE_TOP_FOLDER.to_owned(),
        folders => folders.join("/"),
    }
}

pub fn place_of_most_edits(
    evidence: &Evidence,
    named: &NamedChecks,
    checkouts: &Checkouts,
) -> Option<String> {
    let checkouts = checkouts.with_the_one_it_started_in(evidence.folders.first());
    let written_by_commands = evidence.used.iter().flat_map(|used| match used {
        Used::ByACommand {
            command, folder, ..
        } => {
            let written = files_written_around(command, folder, |ran| named.name(ran));
            [written.before.named, written.after.named].concat()
        }
        Used::Read { .. } => Vec::new(),
    });
    let edited = evidence.edited.iter().map(|edited| edited.file.clone());
    let mut edits: BTreeMap<String, usize> = BTreeMap::new();
    for file in edited.chain(written_by_commands) {
        if let Some(inside) = checkouts.inside(&without_dots(&file)) {
            *edits.entry(place_of(inside)).or_default() += 1;
        }
    }
    let most = edits.values().copied().max()?;
    edits
        .into_iter()
        .find(|(_, count)| *count == most)
        .map(|(place, _)| place)
}

impl Check {
    fn of(run: &CheckRun) -> Check {
        Check {
            at: run.began.map_or(run.asked, |began| began.max(run.asked)),
            verdict: run.verdict,
        }
    }

    fn covers(&self, edit: &Edit) -> bool {
        self.at > edit.at || (self.at == edit.at && !edit.after_the_check_of_its_command)
    }

    fn says(&self) -> AfterTheLastEdit {
        match self.verdict {
            Verdict::Passed => AfterTheLastEdit::Passed,
            Verdict::Failed => AfterTheLastEdit::Failed,
            Verdict::NotKnown => AfterTheLastEdit::ResultUnknown,
            Verdict::EndNotSeen => AfterTheLastEdit::StillRunning,
        }
    }
}

fn after(edit: &Edit, checks: &[Check]) -> AfterTheLastEdit {
    checks
        .iter()
        .filter(|check| check.covers(edit))
        .map(|check| (check.at, check.says()))
        .max()
        .map_or(AfterTheLastEdit::Unchecked, |(_, says)| says)
}

fn last_of<'e>(edits: impl Iterator<Item = &'e Edit>) -> Option<&'e Edit> {
    edits.max_by_key(|edit| (edit.at, edit.after_the_check_of_its_command))
}

fn did_all_it_names(command: &str, folder: &Path, exit: Option<i32>, named: &NamedChecks) -> bool {
    let only_its_check_failed = || {
        let checks = named.run_by(command, Some(folder));
        checks
            .iter()
            .any(|check| check.outcome(exit) == Outcome::Failed)
    };
    exit == Some(0) || only_its_check_failed()
}

pub fn of(
    evidence: &Evidence,
    named: &NamedChecks,
    checkouts: &Checkouts,
) -> Option<Result<Order, WhyUnknown>> {
    let checkouts = checkouts.with_the_one_it_started_in(evidence.folders.first());
    let mut edits: Vec<Edit> = Vec::new();
    let mut may_be_edits: Vec<Edit> = Vec::new();
    for edited in &evidence.edited {
        edits.push(Edit {
            at: edited.asked,
            after_the_check_of_its_command: false,
            parts: checkouts.parts_of([&edited.file]),
        });
    }
    for edited in &evidence.edits_with_no_answer {
        may_be_edits.push(Edit {
            at: edited.asked,
            after_the_check_of_its_command: false,
            parts: checkouts.parts_of([&edited.file]),
        });
    }
    may_be_edits.retain(|edit| !edit.parts.is_empty());
    let mut may_have_written_what_it_does_not_name: Vec<Edit> = Vec::new();
    for used in &evidence.used {
        let Used::ByACommand {
            at,
            command,
            folder,
            exit,
        } = used
        else {
            continue;
        };
        let written = files_written_around(command, folder, |ran| named.name(ran));
        let is_settled = did_all_it_names(command, folder, *exit, named);
        let mut add = |files: &FilesWritten, after_the_check_of_its_command: bool| {
            let edit = |parts| Edit {
                at: *at,
                after_the_check_of_its_command,
                parts,
            };
            let parts = checkouts.parts_of(&files.named);
            if !parts.is_empty() {
                let which = if is_settled {
                    &mut edits
                } else {
                    &mut may_be_edits
                };
                which.push(edit(parts));
            }
            if files.something_not_named {
                may_have_written_what_it_does_not_name.push(edit(BTreeSet::new()));
            }
        };
        add(&written.before, false);
        add(&written.after, true);
    }
    edits.retain(|edit| !edit.parts.is_empty());
    if evidence.unread_lines > 0 {
        return Some(Err(WhyUnknown::LinesNotRead));
    }
    let checks: Vec<Check> = evidence
        .checks
        .iter()
        .filter(|run| !run.name.starts_with(A_JOB))
        .map(Check::of)
        .collect();
    let unsettled = may_be_edits
        .iter()
        .chain(&may_have_written_what_it_does_not_name);
    let may_be_unchecked =
        last_of(unsettled).is_some_and(|edit| after(edit, &checks) == AfterTheLastEdit::Unchecked);
    let Some(last) = last_of(edits.iter()) else {
        return if may_be_unchecked {
            Some(Err(WhyUnknown::MayHaveEdited))
        } else {
            (!may_be_edits.is_empty()).then_some(Err(WhyUnknown::NoEditSettled))
        };
    };
    let after_the_last_edit = after(last, &checks);
    if may_be_unchecked && after_the_last_edit != AfterTheLastEdit::Unchecked {
        return Some(Err(WhyUnknown::MayHaveEdited));
    }
    let parts: BTreeSet<&String> = edits.iter().flat_map(|edit| &edit.parts).collect();
    let by_part = parts
        .into_iter()
        .filter_map(|part| {
            let last = last_of(edits.iter().filter(|edit| edit.parts.contains(part)))?;
            Some((part.clone(), after(last, &checks)))
        })
        .collect();
    let edits_before = |check: &Check| edits.iter().filter(|edit| check.covers(edit)).count();
    let first_failure = checks
        .iter()
        .filter(|check| check.verdict == Verdict::Failed)
        .min_by_key(|check| check.at)
        .map(|check| FirstFailure {
            began_at: check.at,
            edits_before: edits_before(check),
        });
    Some(Ok(Order {
        edits: edits.len(),
        checks: checks.len(),
        edits_before_the_first_check: checks.iter().min_by_key(|check| check.at).map(edits_before),
        first_failure,
        after_the_last_edit,
        by_part,
    }))
}
