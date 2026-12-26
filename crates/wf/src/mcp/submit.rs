use lane::{Finding, FindingKind, HandedIn, SUBMIT_TOOL, SessionScope, Submitted, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{HarnessTool, Place};
use super::start_job::offers_jobs;
use super::{NEEDS_A_UNIT, Served, Server};
use crate::output::Render;
use crate::owner_take::owners_submit_tool;
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: SUBMIT_TOOL,
    says: "End this session: record how it ended, then stop.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units,
    waits: true,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => Some(server.submit_tool(scope)),
        Served::Owner(owner) => owner.taking.is_some().then(owners_submit_tool),
    },
    call: |server, arguments| match &server.session {
        Served::Lane(_) => server.submit(arguments),
        Served::Owner(_) => server.owners_submit(arguments),
    },
};

const FINDINGS_SHAPE: &str = "findings, for fix only: a list of findings, each with kind (new, asked_for or further), asked_before (true or false) and finding, its words";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitArgs {
    outcome: String,
    #[serde(default)]
    report: Option<String>,
    #[serde(default)]
    job: Option<i64>,
    #[serde(default)]
    findings: Vec<Finding>,
}

impl Server<'_> {
    fn submit_tool(&self, scope: &SessionScope) -> Value {
        let outcomes: Vec<&str> = outcomes_of(scope)
            .into_iter()
            .map(Submitted::stored)
            .collect();
        match scope.submitter {
            Submitter::Session if offers_jobs(scope) => json!({
                "name": SUBMIT_TOOL,
                "description": "End this session: record how it ended, then stop. Call it once, as your last action: once it is called the session is over, and a session that keeps running after it is stopped. Leave the final commit to the harness after done.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "outcome": {
                            "type": "string",
                            "enum": outcomes,
                            "description": "done: the work is done. cant: it cannot be done. needs: the owner must decide something first. hands_back: try it again later. waits: nothing is left to do until the job named by job ends; the session is continued then."
                        },
                        "report": {
                            "type": "string",
                            "description": "What was done, why it cannot be done, the question for the owner, why to try later, or what you will do with the job's result"
                        },
                        "job": {
                            "type": "integer",
                            "description": "For waits only: the id of the job this session started to wait on"
                        }
                    },
                    "required": ["outcome", "report"],
                    "additionalProperties": false
                }
            }),
            Submitter::Session => json!({
                "name": SUBMIT_TOOL,
                "description": "End this session: record how it ended, then stop. Call it once, as your last action: once it is called the session is over, and a session that keeps running after it is stopped. Leave the final commit to the harness after done.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "outcome": {
                            "type": "string",
                            "enum": outcomes,
                            "description": "done: the work is done. cant: it cannot be done. needs: the owner must decide something first. hands_back: try it again later."
                        },
                        "report": {
                            "type": "string",
                            "description": "What was done, why it cannot be done, the question for the owner, or why to try later"
                        }
                    },
                    "required": ["outcome", "report"],
                    "additionalProperties": false
                }
            }),
            Submitter::Review => review_submit_tool(scope.may_ask_for_another_approach),
        }
    }

    fn submit(&mut self, arguments: Value) -> Answer {
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let outcomes = outcomes_of(scope);
        let names: Vec<&str> = outcomes.iter().map(|outcome| outcome.stored()).collect();
        let offered = match names.split_last() {
            Some((last, [])) => (*last).to_owned(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
        let report = match scope.may_ask_for_another_approach {
            true => {
                "report, what you checked for pass, or for another_approach why repairing this code will not do and what a new try has to do differently"
            }
            false => "report, what you checked, for pass only",
        };
        let shape = match offers_jobs(scope) {
            _ if scope.submitter == Submitter::Review => {
                format!("submit takes outcome, one of {offered}; {report}; and {FINDINGS_SHAPE}")
            }
            true => format!(
                "submit takes outcome, one of {offered}; report, the text for that outcome; and, for waits only, job, the id of a job this session started"
            ),
            false => format!(
                "submit takes outcome, one of {offered}, and report, the text for that outcome"
            ),
        };
        let args: SubmitArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Some(outcome) =
            Submitted::from_stored(&args.outcome).filter(|outcome| outcomes.contains(outcome))
        else {
            return Answer::refused(format!("{shape}: {:?} is not an outcome", args.outcome));
        };
        let report = match (outcome, args.report) {
            (Submitted::Fix, None) => {
                return match lane::submit_fix(
                    &mut self.store,
                    scope.unit.id,
                    scope.attempt,
                    scope.effect,
                    &args.findings,
                    self.clock.now(),
                ) {
                    Ok(()) => Answer::ok(
                        crate::commands::Submitted {
                            unit: scope.unit.id,
                            attempt: scope.attempt,
                            outcome: outcome.stored(),
                            waits_on: Vec::new(),
                        }
                        .human(),
                    ),
                    Err(error) => Answer::refused(format!("{shape}: {error}")),
                };
            }
            (Submitted::Fix, Some(_)) => {
                return Answer::refused(format!(
                    "{shape}: fix takes no report, so give what it says as findings"
                ));
            }
            (_, Some(_)) if !args.findings.is_empty() => {
                return Answer::refused(format!(
                    "{shape}: findings go with fix only, not with {}",
                    outcome.stored()
                ));
            }
            (_, None) => return Answer::refused(format!("{shape}: missing field `report`")),
            (_, Some(report)) => report,
        };
        match (outcome, args.job) {
            (Submitted::Waits, None) => {
                return Answer::refused(format!("{shape}: waits names the job to wait on"));
            }
            (Submitted::Waits, Some(job)) => {
                return match lane::submit_waits(
                    &mut self.store,
                    scope.unit.id,
                    scope.attempt,
                    scope.effect,
                    jobs::JobId(job),
                    &report,
                    self.clock.now(),
                ) {
                    Ok(()) => Answer::ok(format!(
                        "recorded waits on job {job} for unit {} at attempt {}: the session is over, so stop now. The job keeps running, and this session is continued once it ends.",
                        scope.unit.id, scope.attempt
                    )),
                    Err(error) => Answer::refused(error.to_string()),
                };
            }
            (_, Some(_)) => {
                return Answer::refused(format!(
                    "{shape}: job goes with waits only, not with {}",
                    outcome.stored()
                ));
            }
            (_, None) => {}
        }
        match lane::submit(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            outcome,
            &report,
            self.clock.now(),
        ) {
            Ok(waits_on) => Answer::ok(
                crate::commands::Submitted {
                    unit: scope.unit.id,
                    attempt: scope.attempt,
                    outcome: outcome.stored(),
                    waits_on: waits_on
                        .iter()
                        .map(crate::commands::SubmittedQuestion::of)
                        .collect(),
                }
                .human(),
            ),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn outcomes_of(scope: &SessionScope) -> Vec<Submitted> {
    outcomes(
        scope.submitter,
        offers_jobs(scope),
        scope.may_ask_for_another_approach,
    )
}

fn outcomes(
    submitter: Submitter,
    offers_jobs: bool,
    may_ask_for_another_approach: bool,
) -> Vec<Submitted> {
    submitter
        .outcomes()
        .iter()
        .copied()
        .filter(|outcome| match outcome {
            Submitted::Waits => offers_jobs,
            Submitted::AnotherApproach => may_ask_for_another_approach,
            _ => true,
        })
        .collect()
}

pub(super) fn review_submit_tool(may_ask_for_another_approach: bool) -> Value {
    let (outcome, report) = match may_ask_for_another_approach {
        true => (
            "pass: the work is right as it is. fix: it needs changes before it lands. another_approach: the design is wrong, so the work starts over from the base branch.",
            "For pass: what you checked. For another_approach: why repairing this code will not do, and what a new try has to do differently",
        ),
        false => (
            "pass: the work is right as it is. fix: it needs changes before it lands.",
            "For pass only: what you checked",
        ),
    };
    json!({
        "name": SUBMIT_TOOL,
        "description": "End this review: record its verdict, then stop. Call it once, as your last action: once it is called the review is over. A review only reads: a change to the work tree is undone and the review counts for nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "outcome": {
                    "type": "string",
                    "enum": outcomes(Submitter::Review, false, may_ask_for_another_approach).into_iter().map(Submitted::stored).collect::<Vec<_>>(),
                    "description": outcome
                },
                "report": {
                    "type": "string",
                    "description": report
                },
                "findings": {
                    "type": "array",
                    "description": "For fix only: each finding by itself",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": FindingKind::ALL.map(FindingKind::name),
                                "description": "new: the last fix caused it, or an earlier review asked for it and it is still open. asked_for: something the work was asked to do is missing, or something that worked before the change is broken. further: anything else that was already there when an earlier review looked."
                            },
                            "asked_before": {
                                "type": "boolean",
                                "description": "Whether an earlier review of this work asked for it and it is still open"
                            },
                            "finding": {
                                "type": "string",
                                "description": "Where, what is wrong, and why"
                            }
                        },
                        "required": ["kind", "asked_before", "finding"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["outcome"],
            "additionalProperties": false
        }
    })
}

pub(super) fn review_handed_in(arguments: Value) -> Result<HandedIn, String> {
    let shape = format!(
        "submit takes outcome, one of pass or fix; report, what you checked, for pass only; and {FINDINGS_SHAPE}"
    );
    let args: SubmitArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
    match (args.outcome.as_str(), args.report, args.job) {
        ("pass", Some(report), None) if args.findings.is_empty() => Ok(HandedIn::Pass { report }),
        ("fix", None, None) => Ok(HandedIn::Fix {
            findings: args.findings,
        }),
        (outcome, ..) => Err(format!(
            "{shape}: these arguments do not fit outcome {outcome:?}"
        )),
    }
}
