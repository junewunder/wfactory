pub mod elsewhere;
pub mod here;
pub mod rerun;

use serde::Serialize;
use wf::Checkout;

use crate::branch::pull_request_meant;
use crate::failed::elsewhere::{Elsewhere, FailedHere, OnBase, OtherPullRequests, Ran};
use crate::failed::here::{ActionsJob, OnThisCommit, Outcome, RunHere, passed_and_failed};
use crate::failed::rerun::{EarlierRerun, Rerun, Reruns};
use crate::judged::LeftOut;
use crate::reading::{Check, read};
use crate::text::one_line;

const MOST_CHECKS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    AlsoFailsWithoutThisChange,
    PassedAndFailedOnTheSameCommit,
    SeenOnlyHere,
}

impl Verdict {
    fn in_words(self) -> &'static str {
        match self {
            Verdict::AlsoFailsWithoutThisChange => "also fails without this change",
            Verdict::PassedAndFailedOnTheSameCommit => "passed and failed on the same commit",
            Verdict::SeenOnlyHere => "seen only here",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedCheck {
    pub name: Option<String>,
    pub workflow: Option<String>,
    pub verdict: Verdict,
    pub base_is_known: bool,
    pub on_this_commit: Vec<RunHere>,
    pub on_the_base: Vec<OnBase>,
    pub on_other_pull_requests: OtherPullRequests,
}

impl FailedCheck {
    fn human(&self, base: &str) -> String {
        let name = match (&self.name, &self.workflow) {
            (Some(name), Some(workflow)) => format!("the check {name} ({workflow})"),
            (Some(name), None) => format!("the check {name}"),
            (None, _) => String::from("a check"),
        };
        let but = match (self.verdict, self.base_is_known) {
            (Verdict::SeenOnlyHere, false) => ", but nothing is known of the base",
            _ => "",
        };
        let mut lines = vec![format!("- {name}: {}{but}", self.verdict.in_words())];
        let runs = self.on_this_commit.iter().rev().map(|run| {
            let at = run.at.map(|at| format!(" (began {at})"));
            let url = run.url.as_ref().map(|url| format!(". {url}"));
            format!(
                "On this commit: it {}{}{}",
                run.outcome.in_words(),
                at.unwrap_or_default(),
                url.unwrap_or_default()
            )
        });
        let of_the_base = self.on_the_base.iter().map(|on| on.human(base));
        let evidence = runs
            .chain(of_the_base)
            .chain(self.on_other_pull_requests.human());
        lines.extend(evidence.map(|line| format!("  - {line}")));
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedChecks {
    pub number: u64,
    pub url: String,
    pub head: String,
    pub base: String,
    pub checks: Vec<FailedCheck>,
    pub not_looked_at: usize,
    pub not_known: Vec<String>,
    pub earlier_rerun: Option<EarlierRerun>,
    pub rerun: Option<Rerun>,
    pub left_out: LeftOut,
}

impl FailedChecks {
    pub fn was_started_again(&self) -> bool {
        matches!(&self.rerun, Some(Rerun::Asked { runs, .. }) if !runs.is_empty())
    }

    pub fn human(&self) -> String {
        let says = match self.checks.len() + self.not_looked_at {
            0 => String::from("no check failed on its newest commit"),
            1 => String::from("1 check failed on its newest commit"),
            many => format!("{many} checks failed on its newest commit"),
        };
        let mut lines = vec![format!(
            "#{}: {says}, {}. {}",
            self.number, self.head, self.url
        )];
        lines.extend(self.checks.iter().map(|check| check.human(&self.base)));
        if self.not_looked_at > 0 {
            lines.push(format!(
                "Not looked at: {} more, since only the first {MOST_CHECKS} are",
                self.not_looked_at
            ));
        }
        if !self.not_known.is_empty() {
            lines.push(String::from("Not known:"));
            lines.extend(self.not_known.iter().map(|what| format!("- {what}")));
        }
        match (&self.rerun, &self.earlier_rerun) {
            (Some(rerun), _) => lines.push(rerun.human()),
            (None, Some(earlier)) => lines.push(earlier.human()),
            (None, None) => {}
        }
        lines.extend(self.left_out.human());
        lines.join("\n")
    }
}

fn grouped(checks: &[Check]) -> Vec<Vec<&Check>> {
    let mut groups: Vec<Vec<&Check>> = Vec::new();
    for check in checks {
        match groups
            .iter_mut()
            .find(|group| group[0].same() == check.same())
        {
            Some(group) => group.push(check),
            None => groups.push(vec![check]),
        }
    }
    groups
}

fn judged(
    check: &Check,
    history: Vec<RunHere>,
    elsewhere: &Elsewhere<'_>,
    names_are_read: bool,
) -> FailedCheck {
    let failed_last = history
        .iter()
        .rfind(|run| run.outcome == Outcome::Failed)
        .and_then(|run| run.job);
    let shows_failures = names_are_read && !elsewhere.comes_from_another_repository;
    let mut here = FailedHere::new(check, failed_last, shows_failures);
    let on_the_base = elsewhere.on_the_base(&mut here);
    let on_other_pull_requests = elsewhere.on_others(&mut here);
    let fails_the_same = |ran: &Ran| matches!(ran, Ran::FailedTheSame { .. });
    let verdict = if passed_and_failed(&history) {
        Verdict::PassedAndFailedOnTheSameCommit
    } else if on_the_base.iter().any(|on| fails_the_same(&on.ran))
        || on_other_pull_requests
            .failed
            .iter()
            .any(|on| fails_the_same(&on.ran))
    {
        Verdict::AlsoFailsWithoutThisChange
    } else {
        Verdict::SeenOnlyHere
    };
    FailedCheck {
        name: (names_are_read || check.is_required()).then(|| one_line(check.name())),
        workflow: check.workflow().filter(|_| names_are_read).map(one_line),
        verdict,
        base_is_known: on_the_base.iter().any(|on| on.ran.tells_of_the_check()),
        on_this_commit: history,
        on_the_base,
        on_other_pull_requests,
    }
}

pub fn failed(
    checkout: &Checkout<'_>,
    number: Option<u64>,
    rerun: bool,
) -> anyhow::Result<FailedChecks> {
    let number = pull_request_meant(checkout, number)?;
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let (gh, root) = (&gh, checkout.root);
    let read = read(gh, root, number)?;
    let facts = &read.facts;
    let head = facts.head_ref_oid.as_str();
    let names_are_read = gh.trusted(root, &[&facts.id])?.text(&facts.id);
    let mut not_known: Vec<String> = read.checks.cut("checks").into_iter().collect();
    let known = OnThisCommit::read(gh, root, head);
    if let Err(error) = &known {
        not_known.push(format!(
            "the earlier runs on this commit: {}",
            one_line(&format!("{error:#}"))
        ));
    }
    let mut failed_ones: Vec<(&Check, Vec<RunHere>)> = grouped(&read.checks.items)
        .into_iter()
        .map(|group| {
            (
                group[0],
                OnThisCommit::history_of(known.as_ref().ok(), &group),
            )
        })
        .filter(|(_, history)| history.iter().any(|run| run.outcome == Outcome::Failed))
        .collect();
    let failed_last: Vec<u64> = failed_ones
        .iter()
        .filter_map(|(_, history)| history.last())
        .filter(|run| run.outcome == Outcome::Failed)
        .filter_map(|run| run.job)
        .map(|ActionsJob { run, .. }| run)
        .collect();
    let not_looked_at = failed_ones.len().saturating_sub(MOST_CHECKS);
    failed_ones.truncate(MOST_CHECKS);
    let mut checks = Vec::new();
    if !failed_ones.is_empty() {
        let base = facts.base_ref.as_ref().map(|base| &base.target);
        let elsewhere = Elsewhere::read(gh, root, number, head, base);
        checks.extend(
            failed_ones
                .into_iter()
                .map(|(check, history)| judged(check, history, &elsewhere, names_are_read)),
        );
        not_known.extend(elsewhere.not_known);
    }
    let reruns = Reruns {
        gh,
        root,
        state_dir: checkout.state_dir,
        number,
        head,
    };
    let earlier_rerun = reruns.earlier(known.as_ref().ok())?;
    let rerun = match (rerun, read.is_open()) {
        (false, _) => None,
        (true, true) => Some(reruns.start(&known, &failed_last)?),
        (true, false) => Some(Rerun::NotPossible {
            why: format!("the pull request is {} already", facts.state.to_lowercase()),
        }),
    };
    Ok(FailedChecks {
        number,
        url: facts.url.clone(),
        head: head.to_owned(),
        base: facts.base_ref_name.clone(),
        not_looked_at,
        left_out: LeftOut {
            check_and_file_names: checks.iter().filter(|check| check.name.is_none()).count(),
            ..LeftOut::default()
        },
        checks,
        not_known,
        earlier_rerun,
        rerun,
    })
}
