use std::path::Path;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, AllNeededRun, CheckRunner, Judged, NeededWait, OnTheseFiles, OwnerCheck,
    OwnerCheckRun, OwnerChecks, OwnerScope, Repo, Restart, RunAsk, Unanswered,
};

const NO_CHECKS: &str = "this factory names no check, so nothing can say that these files are good: add one to its program with Factory::owner_check";

#[derive(Debug, Clone, Copy)]
pub struct TreeToCheck<'a> {
    pub tree: &'a Path,
    pub base: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeVerdict {
    Passed { checks: Vec<String> },
    NotPassed { why: String },
    StillRunning { what: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeChecked {
    pub verdict: TreeVerdict,
    pub notes: Vec<String>,
}

pub(crate) fn scope_of(tree: &Path, scope: &OwnerScope) -> anyhow::Result<OwnerScope> {
    anyhow::ensure!(!scope.may_run.is_empty(), NO_CHECKS);
    let on_exact_files = scope
        .may_run
        .iter()
        .cloned()
        .map(OwnerCheck::passing_on_exact_files_alone)
        .collect();
    Ok(OwnerScope {
        checkout: tree.to_path_buf(),
        may_run: on_exact_files,
        ..scope.clone()
    }
    .where_no_job_is_started())
}

pub(crate) fn run_the_checks(
    scope: &OwnerScope,
    runner: &mut CheckRunner<'_>,
    repo: &Repo,
    wait: SignedDuration,
    (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
) -> anyhow::Result<TreeChecked> {
    let ends_at = runner.clock.now().saturating_add(wait)?;
    let ran = needed(scope, runner, repo, wait, (checks, unanswered))?;
    let Some(failed_before) = failed_before_this_call(&ran) else {
        return Ok(judged(&ran));
    };
    let again = RunAsk {
        check: failed_before.to_owned(),
        wait: ends_at
            .duration_since(runner.clock.now())
            .max(SignedDuration::ZERO),
        restart: Restart::Always,
    };
    match scope.run_check(runner, &again, checks, unanswered)?.run {
        OwnerCheckRun::Ended(ended) if ended.judged != Judged::Pass => Ok(TreeChecked {
            verdict: TreeVerdict::NotPassed {
                why: ended.in_words(),
            },
            notes: Vec::new(),
        }),
        OwnerCheckRun::NotReady { .. } | OwnerCheckRun::NotCopied { .. } => Ok(judged(&ran)),
        _ => {
            let left = ends_at
                .duration_since(runner.clock.now())
                .max(SignedDuration::ZERO);
            let ran = needed(scope, runner, repo, left, (checks, unanswered))?;
            Ok(judged(&ran))
        }
    }
}

fn needed(
    scope: &OwnerScope,
    runner: &mut CheckRunner<'_>,
    repo: &Repo,
    wait: SignedDuration,
    (checks, unanswered): (&mut OwnerChecks, &mut Unanswered),
) -> Result<AllNeededRun, lane::Error> {
    let ask = AllNeededAsk { wait, go_on: false };
    scope.run_all_needed(runner, repo, ask, checks, unanswered)
}

fn failed_before_this_call(ran: &AllNeededRun) -> Option<&str> {
    let nothing_else_is_wrong = ran.waits.is_none()
        && ran.not_ready.is_empty()
        && ran.ended.iter().all(|run| run.judged == Judged::Pass);
    ran.needed
        .checks
        .iter()
        .find(|needed| {
            nothing_else_is_wrong && matches!(needed.on_these_files, OnTheseFiles::Failed(_))
        })
        .map(|needed| needed.check.as_str())
}

fn judged(ran: &AllNeededRun) -> TreeChecked {
    let mut notes: Vec<String> = Vec::new();
    if !ran.needed.covered_by_no_check.is_empty() {
        notes.push(format!(
            "no check covers {}",
            ran.needed.covered_by_no_check.join(", ")
        ));
    }
    notes.extend(ran.needed.by_eye.iter().map(|by_eye| {
        let check = &by_eye.check;
        format!("no command can judge {check}, which a person looks at")
    }));
    TreeChecked {
        verdict: verdict(ran),
        notes,
    }
}

fn verdict(ran: &AllNeededRun) -> TreeVerdict {
    match &ran.waits {
        Some(NeededWait::For(OwnerCheckRun::Running { check, job, .. })) => {
            return TreeVerdict::StillRunning {
                what: format!("the check {check} still runs, as job {job}"),
            };
        }
        Some(NeededWait::For(OwnerCheckRun::WaitingForRoom { check, no_room, .. })) => {
            return TreeVerdict::StillRunning {
                what: format!("the check {check} waits for room: {no_room}"),
            };
        }
        Some(NeededWait::For(_) | NeededWait::ToStop(_)) => {
            return TreeVerdict::StillRunning {
                what: String::from("an earlier run on other files is still stopping"),
            };
        }
        None => {}
    }
    let unread = &ran.needed.packages_unread;
    if ran.all_passed() && unread.is_empty() {
        let checks = ran.needed.checks.iter();
        return TreeVerdict::Passed {
            checks: checks.map(|needed| needed.check.clone()).collect(),
        };
    }
    let ended = ran.ended.iter().filter(|run| run.judged != Judged::Pass);
    let mut why: Vec<String> = ended.map(lane::FinishedCheck::in_words).collect();
    why.extend(ran.not_ready.iter().map(OwnerCheckRun::in_words));
    why.extend(unread.iter().map(lane::PackagesUnread::in_words));
    if why.is_empty() {
        let not_passed = ran
            .needed
            .checks
            .iter()
            .filter(|needed| !matches!(needed.on_these_files, OnTheseFiles::Passed(_)));
        let names: Vec<&str> = not_passed.map(|needed| needed.check.as_str()).collect();
        why.push(format!("no pass is on record for {}", names.join(", ")));
    }
    TreeVerdict::NotPassed {
        why: why.join("\n"),
    }
}
