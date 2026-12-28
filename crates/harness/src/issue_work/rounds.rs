use std::path::Path;

use cost::Figures;
use goals::Told;
use wf::{
    Ask, Candidate, Checked, Cx, Gathered, IssueRef, Judged, Outcome, PullRequest, ReviewAsk,
    Reviewed, Said, SessionRef, Stop, UnitId, Verdict, WorkerChoice, Workspace,
};

use super::{Given, Reported, UPDATES, gathered_in, pull_request, review};
use crate::approach::{self, After, Approach};
use crate::arm::{Arm, Session, Task};
use crate::chosen_tests::{self, CheckedBy, Chosen, Gate};
use crate::guide::CalledFor;
use crate::intake::{Assignment, news};
use crate::judge_changes::{self, JudgeChanges};
use crate::no_change::{self, Trees};
use crate::observed::Observed;
use crate::providers::{Attempt, CodexShare, Judge};
use crate::splitting::finish_as_split;
use crate::tell_owner;
use crate::three_plans::{Asked, Planned, Plans};
use crate::{PREVIOUS, acceptance, earlier_findings, gate_shown, review_guides, test_proofs};

const ROUNDS: u32 = 3;

struct Began {
    guides_called_for: Vec<CalledFor>,
    assignment: Assignment,
}

impl Began {
    fn wants_test_proofs(&self) -> bool {
        self.assignment
            .labels
            .iter()
            .any(|label| label == test_proofs::LABEL)
    }
}

#[derive(Default)]
struct Learned {
    report: String,
    told: Option<Told>,
    chosen: Option<Chosen>,
}

pub struct Passed {
    candidate: Candidate,
    checked: Checked,
    gate: Gate,
    learned: Learned,
    observed: Observed,
    reviewer: ReviewAsk,
    attempt: Attempt,
    offers_beside: bool,
    began: Began,
    plans: Option<Plans>,
    earlier_tries: Option<Gathered>,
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

    pub fn offers_beside(&self) -> bool {
        self.offers_beside
    }

    pub fn gate_result(&self) -> &'static str {
        self.gate.result(!self.checked.red_at_base().is_empty())
    }

    pub fn guides_called_for(&self) -> &[CalledFor] {
        &self.began.guides_called_for
    }

    pub fn plans(&self) -> Option<&Plans> {
        self.plans.as_ref()
    }

    pub fn earlier_tries(&self) -> Option<&Gathered> {
        self.earlier_tries.as_ref()
    }

    fn report(&self) -> String {
        let report = &self.learned.report;
        let report = match &self.learned.chosen {
            Some(chosen) => chosen.below(report),
            None => report.clone(),
        };
        self.attempt
            .body(tell_owner::below(&report, self.learned.told.as_ref()))
    }

    pub fn pull_request(
        &self,
        unit: UnitId,
        title: &str,
        repo: &str,
        fix: Ask,
        usage: Option<Figures>,
    ) -> Result<PullRequest, Stop> {
        pull_request(
            Reported {
                unit,
                title: title.to_owned(),
                report: self.report(),
                usage,
            },
            &self.observed,
            repo,
            &self.gate,
            fix,
            self.reviewer.clone(),
        )
    }
}

pub enum Rounds {
    Passed(Box<Passed>),
    Ended(Outcome),
}

enum OneTry {
    Rounds(Rounds),
    AnotherApproachAsked,
}

pub fn rounds(
    cx: &mut Cx<'_>,
    arm: &Arm,
    workspace: &Workspace,
    at: &IssueRef,
    given: &Given,
    share: Option<&CodexShare>,
    latest: impl Fn(&Path) -> Result<Assignment, String> + Clone + Send + Sync + 'static,
) -> Result<Rounds, Stop> {
    loop {
        match one_try(cx, arm, workspace, at, given, share, latest.clone())? {
            OneTry::Rounds(Rounds::Passed(passed)) => return Ok(Rounds::Passed(passed)),
            OneTry::Rounds(Rounds::Ended(outcome)) => {
                return Ok(Rounds::Ended(approach::with_every_try(
                    cx, workspace, outcome,
                )?));
            }
            OneTry::AnotherApproachAsked => match approach::after_a_refusal(cx, workspace)? {
                After::StartsOver => {}
                After::Ends(outcome) => return Ok(Rounds::Ended(outcome)),
            },
        }
    }
}

fn one_try(
    cx: &mut Cx<'_>,
    arm: &Arm,
    workspace: &Workspace,
    at: &IssueRef,
    given: &Given,
    share: Option<&CodexShare>,
    latest: impl Fn(&Path) -> Result<Assignment, String> + Send + Sync + 'static,
) -> Result<OneTry, Stop> {
    let Given {
        issue,
        pictures,
        corrections,
        ..
    } = given;
    let (approach, tree) = Approach::begin(cx, workspace)?;
    let workspace = &tree;
    let began = began_with(cx, arm, workspace, issue)?;
    let acceptance = match acceptance::command(&began.assignment.body) {
        Ok(command) => command,
        Err(why) => return Ok(OneTry::Rounds(Rounds::Ended(Outcome::HandedBack { why }))),
    };
    let mut previous = match cx.previous_attempt()? {
        Some(previous) => Some(cx.gather(workspace, PREVIOUS, |_| {
            serde_json::to_string_pretty(&previous)
        })?),
        None => None,
    };
    let mut attempt = Attempt::begin(cx, workspace, issue, &at.key(), share)?;
    let mut plans = match &arm.three_plans {
        None => None,
        Some(three_plans) => {
            let asked = Asked {
                arm,
                issue: &at.key(),
                given,
                assignment: &began.assignment,
                guides_called_for: &began.guides_called_for,
                worker: attempt.writer(),
                approach: &approach,
            };
            match three_plans.planned(cx, workspace, &asked)? {
                Planned::Plans(plans) => Some(plans),
                Planned::TheOwnersSessionPlansItself => None,
                Planned::EveryPlannerDied { why } => {
                    return Ok(OneTry::Rounds(Rounds::Ended(Outcome::HandedBack { why })));
                }
            }
        }
    };
    let first = began.assignment.clone();
    cx.gather_after_first_session(UPDATES, move |cx, tree| {
        let later = latest(&tree.path)?;
        let answers = cx.answers().map_err(|error| error.to_string())?;
        Ok(news::render(&news::changes(&first, &later)?, &answers)?.unwrap_or_default())
    });
    earlier_findings::gather_from_the_second_fix(cx);
    let mut feedback = match &previous {
        Some(previous) if approach.has_work() => arm.started_before(cx.attempt(), previous),
        Some(_) | None => String::new(),
    };
    if let Some(told) = approach.told_to_the_session(previous.as_ref()) {
        feedback = [feedback, told].join("\n\n").trim_start().to_owned();
    }
    let mut ended: fn(String) -> Ended = Ended::Unjudged;
    let red_base = &began.assignment.red_base;
    let mut gate = given.gate(red_base);
    let mut observed =
        Observed::begin(gate.command(), &workspace.path).with_issue_people(cx.issue_people()?);
    let mut fix_asked_on: Option<String> = None;
    if let Some(plan_first) = &arm.plan_first {
        plan_first.begin(cx, workspace)?;
    }
    let offers_beside = given.may_offer_beside(cx, workspace, began.assignment.checked_by)?;
    let mut fixes = approach.fixes_asked();
    let mut rounds_left = ROUNDS;
    let mut is_a_repair = false;
    while rounds_left > 0 {
        rounds_left -= 1;
        let told = match &mut plans {
            Some(plans) => plans.before_a_repair(&feedback),
            None => feedback.clone(),
        };
        let ask = arm.ask(Session {
            unit: cx.unit(),
            attempt: cx.attempt(),
            task: Task::Work {
                issue: &at.key(),
                feedback: &told,
            },
            picked_worker: attempt.writer(),
            issue: issue.clone(),
            pictures,
            corrections: corrections.clone(),
            previous: previous.take(),
            guides_called_for: &began.guides_called_for,
            plans: plans.as_ref(),
        });
        let mut ask = given.offers(ask, offers_beside);
        ask.read_first.extend(approach.earlier_tries().cloned());
        if std::mem::replace(&mut is_a_repair, true) {
            ask.asks_once_for.clear();
        }
        let mut learned = Learned::default();
        let said = cx.session_until_settled(workspace, &ask, 2)?;
        if let Some(gh) = &given.files_pieces_with
            && let Some(split) = finish_as_split(cx, workspace, gh, &began.assignment, &said)?
        {
            return Ok(OneTry::Rounds(Rounds::Ended(split)));
        }
        let (candidate, report, session) = match work_of(said) {
            Ok(work) => work,
            Err(outcome) => {
                return Ok(OneTry::Rounds(Rounds::Ended(gives_up(
                    cx,
                    Ended::Session(outcome),
                ))));
            }
        };
        if let Some(plans) = &mut plans {
            plans.hear_which_was_built(cx, workspace, &report)?;
        }
        let trees = observe_trees(cx, workspace, &candidate)?;
        if trees.are_the_same() {
            return Ok(OneTry::Rounds(Rounds::Ended(Outcome::Needs {
                question: no_change::question(&report),
            })));
        }
        learned.report = report;
        learned.told = cx.observe(workspace, goals::TOLD_OWNER, |tree| {
            tell_owner::told(&tree.path)
        })?;
        if let Some(plan_first) = &arm.plan_first
            && let Some(why) = plan_first.why_not_sent(cx, workspace, &candidate)?
        {
            ended = Ended::Plan;
            feedback = why;
            continue;
        }
        if began.assignment.checked_by == CheckedBy::ChosenTests {
            let Some((chosen_gate, chosen)) = chosen_tests::gate_chosen(
                cx,
                workspace,
                &candidate,
                &session,
                red_base,
                &given.chosen_run_as,
            )?
            else {
                ended = Ended::NothingChosen;
                feedback = String::from(chosen_tests::NOTHING_CHOSEN);
                continue;
            };
            gate = chosen_gate;
            gate.checks = cx.with_what_failed(workspace, &candidate, &gate.checks)?;
            observed.gated_with(gate.command());
            learned.chosen = Some(chosen);
        }
        let verdict = cx.check(workspace, &candidate, &gate.checks)?;
        observed.begin_round();
        observed.gate(candidate.commit(), &verdict);
        let checked = match verdict {
            Verdict::Pass(checked) => checked,
            Verdict::Fail(findings) => {
                ended = Ended::Gate;
                feedback =
                    arm.wording
                        .gate_failed(&findings.check, &findings.why, &findings.output());
                continue;
            }
            Verdict::NoVerdict { why, .. } => {
                return Ok(OneTry::Rounds(Rounds::Ended(Outcome::HandedBack { why })));
            }
        };
        if let Some(command) = &acceptance {
            let answer = acceptance::measure(cx, workspace, &candidate, command)?;
            observed.acceptance(candidate.commit(), command, &answer);
            match answer {
                Judged::Pass => {}
                Judged::Fail { why, .. } => {
                    ended = Ended::Acceptance;
                    feedback = format!(
                        "Fix the change so the issue's acceptance command passes on the candidate and fails without the change. Rerun the gate.\n{command}\n{why}"
                    );
                    continue;
                }
                Judged::NoVerdict { why } => {
                    let why = format!(
                        "Acceptance could not tell on {} ({why})\n{command}",
                        candidate.commit()
                    );
                    return Ok(OneTry::Rounds(Rounds::Ended(Outcome::HandedBack { why })));
                }
            }
        }
        let mut base_tests = None;
        let mut since_review = None;
        if began.wants_test_proofs() {
            let proofs = test_proofs::measure(cx, workspace, &candidate)?;
            observed.proof(candidate.commit(), &proofs.new_tests);
            observed.proof(candidate.commit(), &proofs.base_tests);
            if let Some(findings) = proofs.findings() {
                ended = Ended::NewTests;
                feedback = findings;
                continue;
            }
            base_tests = proofs.gather_base_tests(cx, workspace)?;
            if let Some(reviewed) = &fix_asked_on {
                let since = test_proofs::measure_since_review(cx, workspace, &candidate, reviewed)?;
                observed.since_review(&since);
                since_review = Some(since.gather(cx, workspace)?);
            }
        }
        let judge_changes = gather_judge_changes(cx, workspace, &candidate, &mut observed)?;
        let shown = gate_shown::gather(
            cx,
            workspace,
            &checked,
            &gate.checks,
            learned.chosen.is_some(),
        )?;
        let guides = review_guides::told_to_the_reviewer(cx, workspace, &candidate)?;
        let judge = attempt.next_judge(cx, workspace)?;
        let mut reviewer = ReviewAsk {
            ..test_proofs::shown_to_the_reviewer(review(at, given, &judge_changes), base_tests)
        };
        approach.tell_the_reviewer(&mut reviewer);
        if let Judge::Reviewer {
            worker,
            is_asked_once,
        } = &judge
        {
            reviewer.worker = worker.clone();
            if *is_asked_once {
                reviewer.asks_what_else = false;
                reviewer.another_approach = None;
            }
        }
        reviewer.read_first.extend(since_review);
        if let Some(shown) = shown {
            gate_shown::tell_the_reviewer(&mut reviewer, shown);
        }
        if let Some(guides) = guides {
            reviewer.prompt = format!("{} {guides}", reviewer.prompt);
        }
        let mut asked = reviewer.clone();
        if let Some(chosen) = &learned.chosen {
            asked.prompt = format!("{} {}", asked.prompt, chosen.told_to_the_reviewer());
        }
        let reviewed = match judge {
            Judge::Reviewer { .. } => {
                let reviewed = cx.review(workspace, &candidate, &asked)?;
                observed.review(candidate.commit(), &reviewed);
                reviewed
            }
            Judge::TheGateAlone => Reviewed::Pass {
                report: String::new(),
            },
        };
        match reviewed {
            Reviewed::Pass { .. } => {}
            Reviewed::Fix { findings } => {
                ended = Ended::Review;
                fixes += 1;
                attempt.sent_back();
                if rounds_left == 0 && fixes == approach::FIXES_BEFORE_A_REVIEW_CHOOSES + 1 {
                    rounds_left = 1;
                }
                fix_asked_on = Some(candidate.commit().to_owned());
                if let Some(plans) = &mut plans {
                    plans.sent_back();
                }
                feedback = arm.wording.review_found(&findings);
                continue;
            }
            Reviewed::AnotherApproach { .. } => return Ok(OneTry::AnotherApproachAsked),
            Reviewed::NoVerdict { why } => {
                return Ok(OneTry::Rounds(Rounds::Ended(Outcome::HandedBack { why })));
            }
        }
        return Ok(OneTry::Rounds(Rounds::Passed(Box::new(Passed {
            candidate,
            checked,
            gate,
            learned,
            observed,
            reviewer,
            attempt,
            offers_beside,
            began,
            plans,
            earlier_tries: approach.earlier_tries().cloned(),
        }))));
    }
    Ok(OneTry::Rounds(Rounds::Ended(gives_up(cx, ended(feedback)))))
}

fn began_with(
    cx: &mut Cx<'_>,
    arm: &Arm,
    workspace: &Workspace,
    issue: &Gathered,
) -> Result<Began, Stop> {
    Ok(Began {
        guides_called_for: arm.guides.gather_called_for(cx, workspace, issue)?,
        assignment: gathered_in(workspace, issue)?,
    })
}

fn observe_trees(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
) -> Result<Trees, Stop> {
    let repo = cx.repo().clone();
    let commit = candidate.commit();
    cx.observe(workspace, no_change::OBSERVED, |tree| {
        let since = repo
            .own_changes_start(&tree.base, commit)
            .map_err(|error| error.to_string())?;
        Trees::of(&tree.path, &since, commit)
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
pub const ACCEPTANCE_FAILED: &str = "acceptance failed";
pub const NEW_TESTS_FAILED: &str = "no new test fails without the change";
pub const NO_PLAN: &str = "no accepted plan";
pub const NO_TESTS_CHOSEN: &str = "no tests chosen";
pub const NO_APPROACH_LEFT: &str = "no approach left";
pub const REVIEW_ROUNDS: &str = "review rounds";
pub const SESSION_ENDED: &str = "session ended";

enum Ended {
    Unjudged(String),
    Plan(String),
    NothingChosen(String),
    Gate(String),
    Acceptance(String),
    NewTests(String),
    Review(String),
    Session(Outcome),
}

fn named(ended: Ended) -> (Option<&'static str>, Outcome) {
    match ended {
        Ended::Unjudged(why) => (None, Outcome::Cant { why }),
        Ended::Plan(why) => (Some(NO_PLAN), Outcome::Cant { why }),
        Ended::NothingChosen(why) => (Some(NO_TESTS_CHOSEN), Outcome::Cant { why }),
        Ended::Gate(why) => (Some(GATE_FAILED), Outcome::Cant { why }),
        Ended::Acceptance(why) => (Some(ACCEPTANCE_FAILED), Outcome::Cant { why }),
        Ended::NewTests(why) => (Some(NEW_TESTS_FAILED), Outcome::Cant { why }),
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

pub fn work_of(said: Said) -> Result<(Candidate, String, SessionRef), Outcome> {
    Err(match said {
        Said::Done {
            candidate,
            report,
            session,
        } => return Ok((candidate, report, session)),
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
        assert_eq!(
            named(Ended::Plan(why())),
            (Some("no accepted plan"), cant())
        );
        assert_eq!(named(Ended::Gate(why())), (Some("gate failed"), cant()));
        assert_eq!(
            named(Ended::NothingChosen(why())),
            (Some("no tests chosen"), cant())
        );
        assert_eq!(
            named(Ended::Acceptance(why())),
            (Some("acceptance failed"), cant())
        );
        assert_eq!(
            named(Ended::NewTests(why())),
            (Some("no new test fails without the change"), cant())
        );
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
