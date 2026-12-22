use wf::{
    Ask, Candidate, Cause, Check, Checked, Cx, Gathered, IssueRef, Outcome, PullRequest, ReviewAsk,
    Reviewed, Said, Stop, UnitId, Verdict, WorkerChoice, Workspace,
};

use super::{GATE_PASSED, NO_NEW_FAILURES, Reported, gate, pull_request, review};
use crate::PREVIOUS;
use crate::arm::{Arm, Session, Task};
use crate::intake::Assignment;
use crate::judge_changes::{self, JudgeChanges};
use crate::observed::Observed;
use crate::providers::{Attempt, CodexShare};
use crate::red_base::RedBase;
use crate::tell_owner::{self, Told};

#[derive(Default)]
struct Learned {
    report: String,
    told: Option<Told>,
}

pub struct Passed {
    candidate: Candidate,
    checked: Checked,
    learned: Learned,
    observed: Observed,
    reviewer: ReviewAsk,
    attempt: Attempt,
    red_base: RedBase,
}

impl Passed {
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }

    pub fn checked(&self) -> &Checked {
        &self.checked
    }

    pub fn writer(&self) -> Option<WorkerChoice> {
        self.attempt.writer()
    }

    pub fn gate_result(&self) -> &'static str {
        if self.checked.red_at_base().is_empty() {
            GATE_PASSED
        } else {
            NO_NEW_FAILURES
        }
    }

    fn report(&self) -> String {
        self.attempt.body(tell_owner::below(
            &self.learned.report,
            self.learned.told.as_ref(),
        ))
    }

    pub fn pull_request(
        &self,
        unit: UnitId,
        title: &str,
        repo: &str,
        fix: Ask,
    ) -> Result<PullRequest, Stop> {
        pull_request(
            Reported {
                unit,
                title: title.to_owned(),
                report: self.report(),
            },
            &self.observed,
            repo,
            &self.red_base,
            fix,
            self.reviewer.clone(),
        )
    }
}

pub enum Rounds {
    Passed(Box<Passed>),
    Ended(Outcome),
}

pub fn rounds(
    cx: &mut Cx<'_>,
    arm: &Arm,
    workspace: &Workspace,
    at: &IssueRef,
    issue: &Gathered,
    share: Option<&CodexShare>,
) -> Result<Rounds, Stop> {
    let red_base = began_with(workspace, issue)?;
    let mut previous = match cx.previous_attempt()? {
        Some(previous) => Some(cx.gather(workspace, PREVIOUS, |_| {
            serde_json::to_string_pretty(&previous)
        })?),
        None => None,
    };
    let mut attempt = Attempt::begin(cx, workspace, issue, &at.key(), share)?;
    let mut feedback = match &previous {
        Some(_) => arm.wording.started_before(cx.attempt()),
        None => String::new(),
    };
    let mut ended: fn(String) -> Ended = Ended::Unjudged;
    let mut observed = Observed::begin(&gate(&red_base), &workspace.path);
    for _ in 0..3 {
        let ask = arm.ask(Session {
            unit: cx.unit(),
            attempt: cx.attempt(),
            task: Task::Work {
                issue: &at.key(),
                feedback: &feedback,
            },
            picked_worker: attempt.writer(),
            issue: issue.clone(),
            previous: previous.take(),
        });
        let mut learned = Learned::default();
        let (candidate, report) = match work_of(cx.session_until_settled(workspace, &ask, 2)?) {
            Ok(work) => work,
            Err(outcome) => return Ok(Rounds::Ended(gives_up(cx, Ended::Session(outcome)))),
        };
        learned.report = report;
        learned.told = cx.observe(workspace, tell_owner::OBSERVED, |tree| {
            tell_owner::told(&tree.path)
        })?;
        let verdict = cx.check(workspace, &candidate, &[Check::Run(gate(&red_base))])?;
        observed.begin_round();
        observed.gate(candidate.commit(), &verdict);
        let checked = match verdict {
            Verdict::Pass(checked) => checked,
            Verdict::Fail(findings) => {
                ended = Ended::Gate;
                feedback =
                    arm.wording
                        .gate_failed(&findings.check, &findings.why, &findings.output_tail);
                continue;
            }
            Verdict::NoVerdict { why, .. } => {
                return Ok(Rounds::Ended(Outcome::HandedBack { why }));
            }
        };
        let judge_changes = gather_judge_changes(cx, workspace, &candidate, &mut observed)?;
        let reviewer = ReviewAsk {
            worker: attempt.next_reviewer(cx, workspace)?,
            ..review(at, issue, &judge_changes)
        };
        let reviewed = cx.review(workspace, &candidate, &reviewer)?;
        observed.review(candidate.commit(), &reviewed);
        match reviewed {
            Reviewed::Pass { .. } => {}
            Reviewed::Fix { findings } => {
                ended = Ended::Review;
                feedback = arm.wording.review_found(&findings);
                continue;
            }
            Reviewed::NoVerdict { why } => return Ok(Rounds::Ended(Outcome::HandedBack { why })),
        }
        return Ok(Rounds::Passed(Box::new(Passed {
            candidate,
            checked,
            learned,
            observed,
            reviewer,
            attempt,
            red_base,
        })));
    }
    Ok(Rounds::Ended(gives_up(cx, ended(feedback))))
}

fn began_with(workspace: &Workspace, issue: &Gathered) -> Result<RedBase, Stop> {
    Assignment::read(&workspace.path.join(issue.relative_path()))
        .map(|gathered| gathered.red_base)
        .map_err(|why| Stop::GatherFailed {
            name: issue.name().to_owned(),
            why,
            cause: Cause::Unclassified,
        })
}

fn gather_judge_changes(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
    observed: &mut Observed,
) -> Result<Gathered, Stop> {
    let repo = cx.repo().clone();
    let commit = candidate.commit();
    let changes = cx.observe(workspace, judge_changes::OBSERVED, |tree| {
        let since = repo
            .own_changes_start(&tree.base, commit)
            .map_err(|error| error.to_string())?;
        JudgeChanges::between(&tree.path, &since, commit)
    })?;
    observed.judge_changes(commit, &changes);
    cx.gather(workspace, judge_changes::GATHERED, |_| {
        Ok::<_, String>(changes.to_text())
    })
}

pub const GATE_FAILED: &str = "gate failed";
pub const REVIEW_ROUNDS: &str = "review rounds";
pub const SESSION_ENDED: &str = "session ended";

enum Ended {
    Unjudged(String),
    Gate(String),
    Review(String),
    Session(Outcome),
}

fn named(ended: Ended) -> (Option<&'static str>, Outcome) {
    match ended {
        Ended::Unjudged(why) => (None, Outcome::Cant { why }),
        Ended::Gate(why) => (Some(GATE_FAILED), Outcome::Cant { why }),
        Ended::Review(why) => (Some(REVIEW_ROUNDS), Outcome::Cant { why }),
        Ended::Session(outcome) => (Some(SESSION_ENDED), outcome),
    }
}

fn gives_up(cx: &mut Cx<'_>, ended: Ended) -> Outcome {
    let (cause, outcome) = named(ended);
    if let Some(cause) = cause {
        cx.name_cause(cause);
    }
    outcome
}

pub fn work_of(said: Said) -> Result<(Candidate, String), Outcome> {
    Err(match said {
        Said::Done {
            candidate, report, ..
        } => return Ok((candidate, report)),
        Said::Cant { why, .. } => Outcome::Cant { why },
        Said::Needs { question, .. } => Outcome::Needs { question },
        Said::HandsBack { why, .. } | Said::Waits { report: why, .. } => {
            Outcome::HandedBack { why }
        }
        Said::Silent => Outcome::HandedBack {
            why: String::from("the session ended without submitting"),
        },
        Said::Lost { how } => Outcome::HandedBack { why: how },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giving_up_names_what_ended_the_work_and_keeps_its_words() {
        let why = || String::from("the last words");
        let cant = || Outcome::Cant { why: why() };
        assert_eq!(named(Ended::Gate(why())), (Some("gate failed"), cant()));
        assert_eq!(named(Ended::Review(why())), (Some("review rounds"), cant()));
        assert_eq!(named(Ended::Unjudged(why())), (None, cant()));
        for (said, words) in [
            (Said::Silent, "the session ended without submitting"),
            (Said::Lost { how: why() }, "the last words"),
        ] {
            assert_eq!(
                work_of(said).map_err(|outcome| named(Ended::Session(outcome))),
                Err((
                    Some("session ended"),
                    Outcome::HandedBack { why: words.into() }
                ))
            );
        }
    }
}
